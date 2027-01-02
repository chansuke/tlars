---- MODULE random_next_state ----
\* The random stream is seeded again from the fingerprint of each state that is expanded, so
\* the graph is the same in every run and the trace to the violation can be regenerated.
EXTENDS Naturals, TLC
VARIABLES x, y
Init == x \in {0, 1} /\ y = 0
Jump == x < 20 /\ x' = x + RandomElement(1..5) /\ y' = RandomElement(0..3)
Stay == x' = x /\ y' = RandomElement(0..3)
Next == Jump \/ Stay \/ Jump
Inv == x < 12
====
