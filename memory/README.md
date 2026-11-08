Owns the guest address space and the memory operations on it.

Guest addresses equal host addresses. `map` copies between those addresses the way `mem_map` does, `read` follows `plat_mem_read`, and `write` stores at that host pointer.
