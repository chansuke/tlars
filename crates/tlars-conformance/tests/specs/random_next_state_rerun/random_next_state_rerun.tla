---- MODULE random_next_state_rerun ----
\* The invariant fails to evaluate. The main thread then expands the state again, drawing the
\* same values since the state seeds its stream too, and the dump holds those edges as well.
EXTENDS Naturals, Sequences, TLC
VARIABLE x
Init == x = RandomElement(0..3)
Next == x' = RandomElement(0..3) \/ x' = RandomElement(0..3)
Inv == x # 3 \/ Head(<<>>) = 1
====
