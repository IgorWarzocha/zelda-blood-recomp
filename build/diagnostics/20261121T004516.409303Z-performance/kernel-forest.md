# Native scheduler handoff in Kokiri

Release `fd840348`, executable `0495c991ac552488d70fb0e1ed269c875060a31716c7f2cca133b7fc48c5489c`,
guest `9bf3a9004c2e0a6d0c9b702ce441c98635e9d01a2ce6680e6cc99aa01f24c9a3`.
Runtime reported compiler `b5ff609285ee76f62a83421f16f6119172ddeee1171276f30caa71f2307255dd`;
this run did not supply an expected compiler ID. Same Quality profile, private
display and Load save as 002739. Window 178 shows the matched Talk trail in
Kokiri with canopy and ground cover. Run exited zero without escalation.

The 12-second causal window has zero dropped records, 39,779 completed
guest SVC returns consumed directly by native owners and 12 displayed
intervals in 11.909 s (1.008 FPS). Baseline 002739: 11 in 11.099 s
(0.991 FPS). The handoff runs; this is not evidence of a throughput gain.
Physical scanout and input latency were not measured.

None of 72 measured command submissions lent a core at the inner boundary.
`host_cb::blocks_virtual_core` already marks that SDK entry as blocking;
the outer host-call boundary gives up the core before entering it. Removed
the redundant inner transaction. The original outer core loan is intact.
