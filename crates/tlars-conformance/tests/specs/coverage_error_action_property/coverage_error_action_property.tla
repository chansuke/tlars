---- MODULE coverage_error_action_property ----
\* TLC evaluates the failing step again to list the nested expressions. That run counts the
\* successors it generates a second time, and the lazy functions it evaluates are copies
\* without a cost model, so the body of F counts in the first run only.
EXTENDS Naturals
VARIABLE x
F == [i \in 0..1 |-> i]
Init == x = 0
Up == x < 3 /\ x' = x + 1
Stay == x' = x
Next == Up \/ Stay
Prop == [][F[x] >= 0]_x
====
