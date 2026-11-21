# Direct publication removed readbacks but slowed Kokiri

Windows 179 (005158) and 181 (005550) show the same Kokiri Talk trail
with foliage. Both private Quality runs exited zero, on guest 9bf3a900
and verified shader compiler b5ff6092. The baseline host was 7bcfb2c2
(executable 363b5dfc); the candidate was a525df7e (83801273).

The lease baseline displayed 12 intervals in 11.550 s (1.039 FPS);
before the lease, 004516 displayed 12 in 11.909 s (1.008 FPS).
That is not a decisive pacing improvement. Only 005550 counted lease
renewals: 2,537 scheduler drives avoided in its 12-second window.

005550 displayed five intervals in 11.946 s (0.419 FPS). Staged CPU
readbacks fell from 2,641 to one, but the CPU copied 85.9 MB directly
from mappings, up from 5.1 MB, despite advancing fewer frames. A single
publication covered as many as 1,100 pages. Vulkan type 3 was coherent
device-local memory without HOST_CACHED. The CPU publication lock covered
the copy. A mapped pointer is not a fast bulk-read path.

3147f7c6 routes multi-page uncached observations through the transfer engine
to cacheable staging. Single-page observations can still use direct release
proofs. Neither this correction nor the rebuilt guest compiler ran in 005550.
