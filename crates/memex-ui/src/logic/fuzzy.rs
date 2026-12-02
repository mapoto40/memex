//! Fuzzy matching for the command palette ("go to note").

/// Scores `candidate` against `query` (case-insensitive subsequence match).
/// Returns the score (higher is better) and the matched character indices.
pub fn score(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(|c| c.to_lowercase()).collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<char> = candidate.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let name_start = chars.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);

    // Prefer a match that starts in the file name; fall back to the whole path.
    let attempt = |from: usize| -> Option<(i32, Vec<usize>)> {
        let mut positions = Vec::with_capacity(q.len());
        let mut total = 0i32;
        let mut qi = 0;
        let mut prev: Option<usize> = None;
        for i in from..lower.len() {
            if qi == q.len() {
                break;
            }
            if lower[i] != q[qi] {
                continue;
            }
            let mut s = 10;
            let boundary = i == 0 || matches!(chars[i - 1], '/' | ' ' | '-' | '_' | '.');
            if boundary {
                s += 15;
            }
            if prev == Some(i.wrapping_sub(1)) {
                s += 20;
            }
            if i >= name_start {
                s += 5;
            }
            if i == name_start {
                s += 15;
            }
            total += s;
            positions.push(i);
            prev = Some(i);
            qi += 1;
        }
        if qi < q.len() {
            return None;
        }
        // Shorter candidates and earlier matches win ties.
        total -= (chars.len() as i32) / 4;
        total -= positions.first().map_or(0, |p| (*p as i32 - name_start as i32).abs().min(20)) / 2;
        Some((total, positions))
    };

    let in_name = attempt(name_start);
    let anywhere = attempt(0);
    match (in_name, anywhere) {
        (Some(a), Some(b)) => Some(if a.0 >= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// Ranks `candidates`, best first; at most `limit` results.
pub fn rank<'a>(
    query: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<(&'a str, Vec<usize>)> {
    let mut hits: Vec<(i32, &'a str, Vec<usize>)> =
        candidates.into_iter().filter_map(|c| score(query, c).map(|(s, pos)| (s, c, pos))).collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())).then_with(|| a.1.cmp(b.1)));
    hits.into_iter().take(limit).map(|(_, c, pos)| (c, pos)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_only() {
        assert!(score("brf", "Clients/brief.md").is_some());
        assert!(score("xyz", "Clients/brief.md").is_none());
        assert!(score("", "anything").is_some());
        assert!(score("BRIEF", "clients/brief.md").is_some());
    }

    #[test]
    fn positions_point_at_matches() {
        let (_, pos) = score("brief", "Clients/brief.md").unwrap();
        assert_eq!(pos, vec![8, 9, 10, 11, 12]);
        let (_, pos) = score("é", "résumé").unwrap();
        assert_eq!(pos, vec![1]);
    }

    #[test]
    fn file_name_beats_folder() {
        let ranked =
            rank("brief", ["brief-notes/other.md", "Clients/Boulangerie/brief.md", "x/brief.md"], 10);
        assert_eq!(ranked[0].0, "x/brief.md");
        assert_eq!(ranked[1].0, "Clients/Boulangerie/brief.md");
    }

    #[test]
    fn consecutive_and_boundaries_win() {
        let ranked = rank("site", ["Projets/Site v2.md", "Process/security-items.md"], 10);
        assert_eq!(ranked[0].0, "Projets/Site v2.md");
        let ranked = rank("cr", ["Clients/compte-rendu.md", "Clients/contrat.md"], 10);
        assert_eq!(ranked[0].0, "Clients/compte-rendu.md");
        assert_eq!(rank("a", ["a", "b", "ab"], 1).len(), 1);
    }
}
