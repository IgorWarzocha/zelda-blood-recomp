# Exact physical buffer unions

- Canonicalize admitted uses by their original native buffer and exact half-open byte ranges. Preserve gaps and each interval's complete stage, access and write scope; a broader barrier or convex hull cannot replace the union.
- Equal-scope contributions may merge at insertion and use a sorted interval union directly. Heterogeneous scopes retain the exact overlap sweep and per-bit reference counts, including transitions where only one contributing scope ends. Preserve the existing empty-stage behavior.
- Canonicalization describes an invocation's physical operands. It does not establish current alias ownership, guest mapping validity, CPU visibility or completion, and retained immutable metadata still needs its original allocation and upload lifetime.
