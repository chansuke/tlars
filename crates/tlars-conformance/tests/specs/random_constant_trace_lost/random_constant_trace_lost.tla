---- MODULE random_constant_trace_lost ----
\* The constant draws before Init does. The worker that prints the trace generates the
\* initial states from a fresh stream, does not find the one the run began with, and TLC
\* dereferences the null before it prints the header of the trace.
EXTENDS Naturals, Sequences, TLC
VARIABLES x, n
First == RandomElement(1..99)
Init == x = <<First, RandomElement(1..1000)>> /\ n = 0
Next == n' = n + 1 /\ x' = IF n = 2 THEN Head(<<>>) ELSE x
====
