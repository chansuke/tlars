---- MODULE dfid_max_set_size ----
\* The successors of one action are collected in a StateVec, which cannot grow past
\* -maxSetSize.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' \in 1..9
====
