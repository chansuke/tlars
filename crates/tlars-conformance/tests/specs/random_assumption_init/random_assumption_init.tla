---- MODULE random_assumption_init ----
\* The assumption, the initial states and the re-run after the error draw one after another
\* from the main thread's stream, so the re-run reaches another initial state.
EXTENDS Naturals, Sequences, TLC
VARIABLE x
ASSUME PrintT(RandomElement(1..1000))
Init == x = RandomElement(1..1000) /\ PrintT(x)
Next == UNCHANGED x
Inv == x = 0 \/ Head(<<>>) = 1
====
