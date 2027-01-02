---- MODULE dump_dfid_dot_liveness ----
\* DFID refuses a temporal property after the liveness dump is open, so its header is left.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 4
Live == <>(x = 2)
====
