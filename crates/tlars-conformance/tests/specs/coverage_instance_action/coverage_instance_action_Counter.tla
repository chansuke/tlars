---- MODULE coverage_instance_action_Counter ----
EXTENDS Naturals
VARIABLES n, limit
Start == n = 0
Step == /\ n < limit
        /\ n' = n + 1
Done == n = limit
Within == n <= limit
====
