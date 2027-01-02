---- MODULE dump_dot_liveness_shared ----
\* Each solution opens the same file and writes it from its start, so the file holds whatever
\* their buffers wrote last at each position.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x < 90 /\ x' = x + 1
Live == <>(x = 90)
Again == []<>(x = 80)
====
