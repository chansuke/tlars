---- MODULE dump_dot_all_options ----
EXTENDS Naturals
VARIABLES x, s
Init == x = 0 /\ s = "q\"uote"
A(i) == /\ x' = x + i
        /\ x' < 4
        /\ UNCHANGED s
B == x > 1 /\ x' = 0 /\ s' = "back\\slash"
Next == (\E i \in {1, 2} : A(i)) \/ B
Small == x < 3
Steps == x' # 2 \/ x = 0
Live == <>(x = 0)
====
