---- MODULE dfid_named_register ----
\* The registers belong to the DFID worker, of which there is none while the initial states
\* are computed.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0 /\ TLCSet("s:seen", 1)
Next == x' = x
====
