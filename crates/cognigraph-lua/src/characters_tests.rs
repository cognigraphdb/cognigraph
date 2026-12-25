use super::between;

/// `string.sub`, whose rules for positions these are, over a list.
fn expected(text: &str, first: i64, last: i64) -> String {
    let all: Vec<char> = text.chars().collect();
    let count = all.len() as i128;
    let place = |position: i64| match i128::from(position) {
        position @ 0.. => position,
        position => (count + position + 1).max(0),
    };
    let (first, last) = (place(first).max(1), place(last).min(count));
    (first..=last)
        .map(|position| all[position as usize - 1])
        .collect()
}

#[test]
fn positions_mean_what_they_do_in_string_sub() {
    let edges = [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX];
    let positions: Vec<i64> = (-8..=8).chain(edges).collect();
    for text in ["", "a", "é", "aé漢🙂z", "漢字かな", "e\u{301}x"] {
        for &first in &positions {
            for &last in &positions {
                assert_eq!(
                    between(text, first, last),
                    expected(text, first, last),
                    "{text:?} {first} {last}"
                );
            }
        }
    }
}
