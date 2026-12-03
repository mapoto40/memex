//! Vector helpers: normalization, (de)serialization and brute-force search.

use rayon::prelude::*;

/// Rows scored per parallel task. Below a few thousand rows the scan is
/// faster than waking the thread pool.
const PAR_ROWS: usize = 4096;

/// Scales `vector` to unit length. Returns false (leaving it untouched) when
/// its norm is zero or not finite, in which case it cannot be compared.
pub fn normalize(vector: &mut [f32]) -> bool {
    let norm = dot(vector, vector).sqrt();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return false;
    }
    for x in vector.iter_mut() {
        *x /= norm;
    }
    true
}

/// Dot product. For unit vectors this is the cosine similarity.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Eight independent accumulators let the compiler vectorize the loop;
    // a single running sum cannot be reordered under IEEE rules.
    let mut lanes = [0.0f32; 8];
    let len = a.len().min(b.len());
    let split = len - len % 8;
    let (xs, _) = a[..split].as_chunks::<8>();
    let (ys, _) = b[..split].as_chunks::<8>();
    for (x, y) in xs.iter().zip(ys) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    let tail: f32 = a[split..len].iter().zip(&b[split..len]).map(|(x, y)| x * y).sum();
    lanes.iter().sum::<f32>() + tail
}

/// Serializes a vector as little-endian `f32`s (the database format).
pub fn to_bytes(vector: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vector.len() * 4);
    for x in vector {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// Appends the little-endian `f32`s of `bytes` to `out`. Returns false,
/// appending nothing, when `bytes` does not hold exactly `dim` values.
pub fn extend_from_bytes(out: &mut Vec<f32>, bytes: &[u8], dim: usize) -> bool {
    if bytes.len() != dim * 4 {
        return false;
    }
    out.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
    true
}

/// Scores every row of `matrix` (row-major, `dim` columns) against `query`.
///
/// Rows for which `include` returns false are not computed at all and get
/// [`f32::NEG_INFINITY`]: nothing about them can show in a result or in the
/// time the scan takes beyond the cost of the check itself.
pub fn scores(
    matrix: &[f32],
    dim: usize,
    query: &[f32],
    include: &(dyn Fn(usize) -> bool + Sync),
) -> Vec<f32> {
    if dim == 0 || query.len() != dim {
        return Vec::new();
    }
    let rows = matrix.len() / dim;
    let score_row = |row: usize| {
        if include(row) {
            dot(&matrix[row * dim..(row + 1) * dim], query)
        } else {
            f32::NEG_INFINITY
        }
    };
    if rows < PAR_ROWS * 2 {
        return (0..rows).map(score_row).collect();
    }
    let mut out = vec![f32::NEG_INFINITY; rows];
    out.par_chunks_mut(PAR_ROWS).enumerate().for_each(|(block, slots)| {
        for (i, slot) in slots.iter_mut().enumerate() {
            *slot = score_row(block * PAR_ROWS + i);
        }
    });
    out
}

/// The `k` best `(index, score)` pairs of `scores`, best first. Entries equal
/// to [`f32::NEG_INFINITY`] or NaN are never returned; ties go to the lower
/// index so that results are stable.
pub fn top_k(scores: &[f32], k: usize) -> Vec<(usize, f32)> {
    let mut best: Vec<(usize, f32)> =
        scores.iter().copied().enumerate().filter(|(_, s)| s.is_finite()).collect();
    let by_rank = |a: &(usize, f32), b: &(usize, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
    if best.len() > k {
        if k == 0 {
            return Vec::new();
        }
        best.select_nth_unstable_by(k - 1, by_rank);
        best.truncate(k);
    }
    best.sort_unstable_by(by_rank);
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pseudo_random(seed: u64, len: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % 2001) as f32 / 1000.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn normalization() {
        let mut v = vec![3.0, 4.0];
        assert!(normalize(&mut v));
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
        assert!((dot(&v, &v) - 1.0).abs() < 1e-6);
        let mut zero = vec![0.0; 7];
        assert!(!normalize(&mut zero));
        assert_eq!(zero, vec![0.0; 7]);
        let mut bad = vec![f32::NAN, 1.0];
        assert!(!normalize(&mut bad));
        for len in [1, 7, 8, 9, 31, 256] {
            let mut v = pseudo_random(len as u64, len);
            assert!(normalize(&mut v));
            assert!((dot(&v, &v) - 1.0).abs() < 1e-5, "len {len}");
        }
    }

    #[test]
    fn dot_matches_the_naive_sum() {
        for len in [0, 1, 5, 8, 13, 16, 100, 257] {
            let (a, b) = (pseudo_random(1 + len as u64, len), pseudo_random(99 + len as u64, len));
            let naive: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
            assert!((dot(&a, &b) - naive).abs() < 1e-3, "len {len}");
        }
    }

    #[test]
    fn bytes_roundtrip() {
        let v = vec![0.0, -1.5, f32::MAX, 1e-20];
        let bytes = to_bytes(&v);
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[4..8], &(-1.5f32).to_le_bytes());
        let mut back = Vec::new();
        assert!(extend_from_bytes(&mut back, &bytes, 4));
        assert_eq!(back, v);
        assert!(!extend_from_bytes(&mut back, &bytes, 3));
        assert!(!extend_from_bytes(&mut back, &bytes[..15], 4));
        assert_eq!(back.len(), 4);
    }

    #[test]
    fn top_k_matches_a_naive_implementation() {
        let dim = 24;
        // Large enough to take the parallel path.
        let rows = PAR_ROWS * 2 + 777;
        let mut matrix = pseudo_random(7, rows * dim);
        matrix.chunks_mut(dim).for_each(|row| {
            normalize(row);
        });
        let mut query = pseudo_random(8, dim);
        normalize(&mut query);
        let include = |row: usize| !row.is_multiple_of(5);

        let scored = scores(&matrix, dim, &query, &include);
        assert_eq!(scored.len(), rows);
        let mut naive: Vec<(usize, f32)> = (0..rows)
            .filter(|row| include(*row))
            .map(|row| {
                (row, matrix[row * dim..(row + 1) * dim].iter().zip(&query).map(|(x, y)| x * y).sum::<f32>())
            })
            .collect();
        naive.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));

        for k in [0, 1, 10, 500, rows * 2] {
            let got = top_k(&scored, k);
            assert_eq!(got.len(), k.min(naive.len()), "k {k}");
            for ((gi, gs), (ni, ns)) in got.iter().zip(&naive) {
                assert!((gs - ns).abs() < 1e-4, "k {k}: {gs} vs {ns}");
                // Indexes agree unless two scores are within rounding of each other.
                assert!(gi == ni || (gs - ns).abs() < 1e-5, "k {k}: row {gi} vs {ni}");
                assert!(include(*gi));
            }
        }
        // The sequential path gives the same scores.
        let small = scores(&matrix[..100 * dim], dim, &query, &include);
        assert_eq!(small, scored[..100]);
        // A wrong query size scores nothing rather than reading out of bounds.
        assert!(scores(&matrix, dim, &query[..dim - 1], &include).is_empty());
    }

    #[test]
    fn top_k_is_stable_on_ties_and_skips_excluded_rows() {
        let scored = vec![0.5, f32::NEG_INFINITY, 0.9, 0.5, f32::NAN, 0.5];
        assert_eq!(top_k(&scored, 3), vec![(2, 0.9), (0, 0.5), (3, 0.5)]);
        assert_eq!(top_k(&scored, 10).len(), 4);
    }
}
