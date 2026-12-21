use cold_total::total;

#[test]
fn sums_values() {
    assert_eq!(total(&[3, -2, 9]), 10);
}

#[test]
fn empty_is_zero() {
    assert_eq!(total(&[]), 0);
}
