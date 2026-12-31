---- MODULE coverage_let_context_LibA ----
EXTENDS Naturals
CONSTANT size
VARIABLE slot
ASSUME Bounded == size \in 0..9
Double(i) == i + i
Limit == size + 1
Zero == 0 * Limit
RECURSIVE Sum(_)
Sum(n) == IF n = 0 THEN 0 ELSE n + Sum(n - 1)
Apply(Op(_), v) == Op(v)
THEOREM Even == \A i \in 0..size : Apply(Double, i) % 2 = 0
THEOREM Step == slot' = Sum(3) + slot
====
