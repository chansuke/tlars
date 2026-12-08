---- MODULE stats_basic_disjuncts ----
\* Two contexts of one definition (`Up(1)`, `Up(2)`) reduce to one vertex, two inline
\* disjuncts of `Next` are vertices of their own, and `Stay` is never taken from `Reset`.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Up(d) == x < 4 /\ x' = x + d
Stay == x' = x
Reset == x = 4 /\ x' = 0
Next == \E d \in {1, 2} : Up(d) \/ Stay \/ Reset \/ (x = 3 /\ x' = 4) \/ (x = 1 /\ x' = 3)
====
