mod common;

install!();

#[test]
fn measures_peak_and_retained() {
    let (kept, usage) = common::measure(|| {
        let scratch = vec![0u8; 4096];
        drop(scratch);
        vec![0u8; 1024]
    });
    assert_eq!(kept.len(), 1024);
    assert!(usage.peak >= 4096, "{usage:?}");
    assert_eq!(usage.retained, 1024, "{usage:?}");
    assert_eq!(usage.allocations, 2, "{usage:?}");
}
