---- MODULE get_or_default_simulate ----
EXTENDS Naturals, TLC, TLCExt
VARIABLE x
\* The simulator has registers too: only the first read finds nothing.
Init == x = 0
Next == x < 2 /\ x' = x + 1
Con == /\ PrintT(<<TLCGetOrDefault(1, "none"), TLCGetOrDefault("s:n", "none")>>)
       /\ TLCSet(1, x)
       /\ TLCSet("s:n", x)
====
