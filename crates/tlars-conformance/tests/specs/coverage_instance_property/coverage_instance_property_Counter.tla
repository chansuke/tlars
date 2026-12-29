---- MODULE coverage_instance_property_Counter ----
EXTENDS Naturals
VARIABLES n, limit
Init == n = 0 /\ limit = 2
Step == n < limit /\ n' = n + 1 /\ UNCHANGED limit
Reset == n' = 0 /\ limit' = limit + 1
Bounded == n <= limit
Spec == Init /\ [][Step \/ Reset]_<<n, limit>> /\ []Bounded
====
