use crate::svc::{classify, known, Svc, SvcOwner};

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

#[test]
fn preemption_sync_belongs_to_the_kernel() {
    let svc = classify(0x36).unwrap();
    assert_eq!(svc, Svc::SynchronizePreemptionState);
    assert_eq!(svc.owner(), SvcOwner::Kernel);
}

#[test]
fn routed_calls_keep_their_owners() {
    assert_eq!(Svc::CreateTransferMemory.owner(), SvcOwner::Ipc);
    assert_eq!(Svc::SendSyncRequest.owner(), SvcOwner::Ipc);
    assert_eq!(Svc::QueryMemory.owner(), SvcOwner::Memory);
    assert_eq!(Svc::ExitProcess.owner(), SvcOwner::Entry);
    assert_eq!(Svc::MapSharedMemory.owner(), SvcOwner::Unimplemented);
}
