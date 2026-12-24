//! The word that was probably meant.

/// The candidate `word` is most likely a slip for, ignoring case: one letter
/// missing, extra, wrong or swapped with its neighbour, two in a longer word.
/// Of equally near ones, one that starts with the same letter; never `word`
/// itself.
pub(crate) fn nearest<'a>(
    word: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let word: Vec<char> = word.chars().take(33).collect();
    let allowed = match word.len() {
        3..=5 => 1,
        6..=32 => 2,
        _ => return None,
    };
    candidates
        .into_iter()
        .map(|candidate| (slips(&word, candidate), candidate))
        .filter(|(slips, _)| (1..=allowed).contains(slips))
        .min_by_key(|(slips, candidate)| {
            let first = candidate.chars().next();
            let same = first.is_some_and(|c| c.eq_ignore_ascii_case(&word[0]));
            (*slips, !same)
        })
        .map(|(_, candidate)| candidate)
}

/// Edit distance in which swapping two neighbours is one step.
fn slips(word: &[char], candidate: &str) -> usize {
    let same = |a: char, b: char| a.eq_ignore_ascii_case(&b);
    let other: Vec<char> = candidate.chars().collect();
    let mut before = vec![0; other.len() + 1];
    let mut last: Vec<usize> = (0..=other.len()).collect();
    for i in 1..=word.len() {
        let mut row = vec![i; other.len() + 1];
        for j in 1..=other.len() {
            let replaced = last[j - 1] + usize::from(!same(word[i - 1], other[j - 1]));
            row[j] = replaced.min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && same(word[i - 1], other[j - 2]) && same(word[i - 2], other[j - 1])
            {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut last, row);
    }
    last[other.len()]
}
