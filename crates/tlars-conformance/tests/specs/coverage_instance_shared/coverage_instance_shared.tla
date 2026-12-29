---- MODULE coverage_instance_shared ----
\* The operators of one INSTANCE share its substitutions, so an action that uses several of
\* them counts every substituted expression at the last use the cost model creator visits.
\* A second INSTANCE of the same module has substitutions of its own.
EXTENDS Naturals
VARIABLES x, y
B == INSTANCE coverage_instance_shared_Ring WITH size <- 2 + 1, slot <- y
C == INSTANCE coverage_instance_shared_Ring WITH size <- 1 + 1, slot <- x
Init == /\ B!Empty
        /\ x = B!Last - B!Last
Next == /\ x' = B!Index(x + 1)
        /\ B!Write(C!Last)
Inv == B!Index(x) = x /\ C!Last = 1 /\ B!Last = 2
====
