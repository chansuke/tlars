---- MODULE user_file_print_output ----
EXTENDS TLC, Naturals
VARIABLE x
Long == [i \in 1..30 |-> i * 1000]
Init == /\ x = 0
        /\ PrintT(Long)
        /\ PrintT("text")
Next == /\ x < 2
        /\ x' = x + 1
        /\ Print(<<x, Long>>, TRUE)
====
