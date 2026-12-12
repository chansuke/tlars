---- MODULE coverage_instance_spec_Counter ----
EXTENDS Naturals
VARIABLES n, limit
Init == n = 0 /\ limit = 2
Step == /\ n < limit
        /\ n' = n + 1
        /\ UNCHANGED limit
Reset == /\ n = limit
         /\ limit < 4
         /\ n' = 0
         /\ limit' = limit + 1
Next == Step \/ Reset
Spec == Init /\ [][Next]_<<n, limit>>
====
