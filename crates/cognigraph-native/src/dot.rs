//! Exact signed dot product for owned and memory-mapped quantized rows.

/// Even -128 * -128 summed 32,768 times fits in i32. Widen only
/// the partial sums so the inner loop can use packed arithmetic.
#[inline]
pub(crate) fn dot<T: Copy>(a: &[i8], b: &[T], signed: impl Fn(T) -> i8) -> i64 {
    const CHUNK: usize = 32768;
    debug_assert_eq!(a.len(), b.len());
    a.chunks(CHUNK)
        .zip(b.chunks(CHUNK))
        .map(|(left, right)| {
            let sum: i32 = left
                .iter()
                .zip(right)
                .map(|(&x, &y)| i32::from(x) * i32::from(signed(y)))
                .sum();
            i64::from(sum)
        })
        .sum()
}

#[test]
fn signed_products_agree_across_chunks() {
    for n in [0, 1, 7, 383, 384, 1536, 32767, 32768, 32769, 131073, 262145] {
        for x in [-128, -127, 0, 127] {
            for y in [-128, -127, 0, 127] {
                let a = vec![x; n];
                let b = vec![y; n];
                let bytes = vec![y as u8; n];
                let expected = n as i64 * i64::from(x) * i64::from(y);
                assert_eq!(dot(&a, &b, |v| v), expected);
                assert_eq!(dot(&a, &bytes, |v| v as i8), expected);
            }
        }
    }
}
