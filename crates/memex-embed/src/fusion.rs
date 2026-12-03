//! Reciprocal rank fusion of several ranked lists.

use std::collections::HashMap;
use std::hash::Hash;

/// The constant of the original RRF paper (Cormack et al., 2009): large
/// enough that one list's first place does not outweigh agreement between
/// lists further down.
pub const RRF_K: f32 = 60.0;

/// One fused entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Fused<K> {
    /// The item.
    pub key: K,
    /// Sum over the lists containing it of `1 / (k + rank)`, ranks starting at 1.
    pub score: f32,
    /// Zero-based position of the item in each input list, when present.
    pub ranks: Vec<Option<usize>>,
}

/// Merges ranked lists (best first) into one ranking.
///
/// Only ranks matter, never the lists' own scores, which is what makes it
/// usable for BM25 and cosine scores that live on unrelated scales. An item
/// listed twice in one list counts at its best position. Ties are broken by
/// the best single rank, then by first appearance, so the output is
/// deterministic.
pub fn reciprocal_rank_fusion<K: Eq + Hash + Clone>(lists: &[&[K]], k: f32) -> Vec<Fused<K>> {
    let mut order: Vec<Fused<K>> = Vec::new();
    let mut position: HashMap<K, usize> = HashMap::new();
    for (list_index, list) in lists.iter().enumerate() {
        for (rank, key) in list.iter().enumerate() {
            let slot = *position.entry(key.clone()).or_insert_with(|| {
                order.push(Fused { key: key.clone(), score: 0.0, ranks: vec![None; lists.len()] });
                order.len() - 1
            });
            let entry = &mut order[slot];
            if entry.ranks[list_index].is_none() {
                entry.ranks[list_index] = Some(rank);
                entry.score += 1.0 / (k + rank as f32 + 1.0);
            }
        }
    }
    let best_rank = |f: &Fused<K>| f.ranks.iter().flatten().min().copied().unwrap_or(usize::MAX);
    // The sort is stable: remaining ties keep their order of first appearance.
    order.sort_by(|a, b| b.score.total_cmp(&a.score).then(best_rank(a).cmp(&best_rank(b))));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(fused: &[Fused<&'static str>]) -> Vec<&'static str> {
        fused.iter().map(|f| f.key).collect()
    }

    #[test]
    fn agreement_beats_a_single_first_place() {
        let keyword = ["a", "b", "c"];
        let semantic = ["d", "b", "e"];
        let fused = reciprocal_rank_fusion(&[&keyword, &semantic], RRF_K);
        assert_eq!(fused[0].key, "b");
        assert_eq!(fused[0].ranks, vec![Some(1), Some(1)]);
        assert!((fused[0].score - 2.0 / 62.0).abs() < 1e-6);
        // Then the two first places, in order of first appearance.
        assert_eq!(keys(&fused), ["b", "a", "d", "c", "e"]);
        assert_eq!(fused[1].ranks, vec![Some(0), None]);
        assert_eq!(fused[2].ranks, vec![None, Some(0)]);
    }

    #[test]
    fn a_single_list_keeps_its_order() {
        let only = ["x", "y", "z"];
        assert_eq!(keys(&reciprocal_rank_fusion(&[&only], RRF_K)), ["x", "y", "z"]);
        assert_eq!(keys(&reciprocal_rank_fusion(&[&only, &[]], RRF_K)), ["x", "y", "z"]);
        assert!(reciprocal_rank_fusion::<&str>(&[&[], &[]], RRF_K).is_empty());
    }

    #[test]
    fn scores_decrease_and_are_symmetric_in_the_lists() {
        let a = ["n1", "n2", "n3", "n4"];
        let b = ["n3", "n5", "n1"];
        let ab = reciprocal_rank_fusion(&[&a, &b], RRF_K);
        let ba = reciprocal_rank_fusion(&[&b, &a], RRF_K);
        assert!(ab.windows(2).all(|w| w[0].score >= w[1].score));
        for entry in &ab {
            let other = ba.iter().find(|f| f.key == entry.key).unwrap();
            assert!((entry.score - other.score).abs() < 1e-7);
        }
        // Every input appears exactly once.
        let mut all = keys(&ab);
        all.sort_unstable();
        assert_eq!(all, ["n1", "n2", "n3", "n4", "n5"]);
    }

    #[test]
    fn duplicates_count_once_at_their_best_rank() {
        let list = ["a", "b", "a"];
        let fused = reciprocal_rank_fusion(&[&list], RRF_K);
        assert_eq!(keys(&fused), ["a", "b"]);
        assert!((fused[0].score - 1.0 / 61.0).abs() < 1e-7);
    }

    #[test]
    fn removing_items_from_a_list_never_reorders_the_rest_of_that_list() {
        // What a permission filter does: hidden items are simply absent.
        let full = ["a", "h1", "b", "h2", "c"];
        let visible = ["a", "b", "c"];
        let fused_full: Vec<_> = keys(&reciprocal_rank_fusion(&[&full], RRF_K))
            .into_iter()
            .filter(|k| !k.starts_with('h'))
            .collect();
        assert_eq!(fused_full, keys(&reciprocal_rank_fusion(&[&visible], RRF_K)));
    }
}
