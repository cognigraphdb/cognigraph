/// Compute cosine similarity between two vectors.
///
/// Returns 0.0 if either vector has zero magnitude or if lengths differ.
pub fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0;
    let mut mag_a = 0.0;
    let mut mag_b = 0.0;

    for i in 0..a.len() {
        dot += a[i] * b[i];
        mag_a += a[i] * a[i];
        mag_b += b[i] * b[i];
    }

    let denom = mag_a.sqrt() * mag_b.sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

/// `vector` scaled to length one, so a later comparison is one dot product.
/// `None` for an empty vector, one with a non-finite component, or one of
/// length zero: such a vector has no direction to compare.
pub fn unit_vector(vector: &[f64]) -> Option<Vec<f64>> {
    // An empty vector has length zero; a NaN or infinite component, or one
    // large enough to overflow the sum of squares, gives a length that is
    // not finite.
    let length = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    if length == 0.0 || !length.is_finite() {
        return None;
    }
    Some(vector.iter().map(|value| value / length).collect())
}

/// Cosine similarity of two unit vectors; `None` when their lengths differ.
pub fn unit_similarity(a: &[f64], b: &[f64]) -> Option<f64> {
    (a.len() == b.len()).then(|| a.iter().zip(b).map(|(x, y)| x * y).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_identical_vectors() {
        let v = vec![1.0, 2.0, 3.0];
        let sim = cosine_similarity(&v, &v);
        assert!((sim - 1.0).abs() < 1e-10);
    }

    #[test]
    fn test_orthogonal_vectors() {
        let a = vec![1.0, 0.0];
        let b = vec![0.0, 1.0];
        let sim = cosine_similarity(&a, &b);
        assert!(sim.abs() < 1e-10);
    }

    #[test]
    fn test_opposite_vectors() {
        let a = vec![1.0, 0.0];
        let b = vec![-1.0, 0.0];
        let sim = cosine_similarity(&a, &b);
        assert!((sim + 1.0).abs() < 1e-10);
    }

    #[test]
    fn test_empty_vectors() {
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
    }

    #[test]
    fn test_mismatched_lengths() {
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn test_zero_vector() {
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn unit_vectors_compare_as_cosine_similarity() {
        let a = unit_vector(&[3.0, 4.0]).unwrap();
        let b = unit_vector(&[4.0, 3.0]).unwrap();
        let expected = cosine_similarity(&[3.0, 4.0], &[4.0, 3.0]);
        assert!((unit_similarity(&a, &b).unwrap() - expected).abs() < 1e-12);
        assert_eq!(unit_similarity(&a, &[1.0]), None);
    }

    #[test]
    fn vectors_without_a_direction_have_no_unit_vector() {
        for vector in [
            vec![],
            vec![0.0, 0.0],
            vec![f64::NAN, 1.0],
            vec![f64::INFINITY, 0.0],
            vec![1e300, 1e300],
        ] {
            assert_eq!(unit_vector(&vector), None, "{vector:?}");
        }
    }
}
