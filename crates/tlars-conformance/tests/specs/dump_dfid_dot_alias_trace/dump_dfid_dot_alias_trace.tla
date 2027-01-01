---- MODULE dump_dfid_dot_alias_trace ----
\* DFIDModelChecker has no trace to answer TLCExt!Trace from, and the label shows that. The
\* worker picks states with an unseeded generator, so each state has one successor here.
EXTENDS Naturals, TLCExt
VARIABLE x
Init == x = 0
Next == x < 3 /\ x' = x + 1
Shown == [x |-> x, trace |-> Trace]
====
