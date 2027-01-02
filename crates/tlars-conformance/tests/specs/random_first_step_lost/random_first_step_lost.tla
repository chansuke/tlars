---- MODULE random_first_step_lost ----
\* The first step violates the property. The worker's random stream is still seeded for the
\* initial state, so printing the trace draws on from there, does not find the successor
\* again, and TLC dereferences the null.
EXTENDS Integers, TLC
VARIABLE x
Init == x = 50
Next == x' = RandomElement(1..1000) - 1000
Grows == [][x' >= x]_x
====
