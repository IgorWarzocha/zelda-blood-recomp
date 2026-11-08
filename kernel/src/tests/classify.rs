use crate::svc::{classify, known};

#[test]
fn every_named_immediate_is_unique_and_classified() {
    let mut seen = Vec::new();
    for svc in known() {
        let imm = svc.imm();
        assert!(!seen.contains(&imm), "duplicate {imm:#x}");
        seen.push(imm);
        assert_eq!(classify(imm), Some(*svc));
    }
    assert!(classify(0x1E).is_none());
}
