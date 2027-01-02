---- MODULE dump_dot_unclosed ----
\* TLC ends without closing the dump when an initial state violates an invariant, which
\* loses what its writer still buffers.
EXTENDS Naturals
VARIABLE x
Init == x \in 0..400
Next == UNCHANGED x
Inv == x # 390
====
