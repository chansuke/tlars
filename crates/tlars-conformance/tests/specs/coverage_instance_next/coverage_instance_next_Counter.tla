---- MODULE coverage_instance_next_Counter ----
EXTENDS Naturals
VARIABLES n, limit
Step == /\ n < limit
        /\ n' = n + 1
        /\ UNCHANGED limit
Reset == /\ n = limit
         /\ limit < 4
         /\ n' = 0
         /\ limit' = limit + 1
Next == Step \/ Reset
Ok == n <= limit
====
