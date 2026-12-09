---- MODULE dfid_tlcget_counters ----
\* DFIDModelChecker keeps AbstractChecker's counters, which are all -1.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == PrintT(<<TLCGet("generated"), TLCGet("distinct"), TLCGet("diameter"), TLCGet("queue")>>) /\ x' = (x + 1) % 2
====
