---- MODULE possible_native_rebound ----
EXTENDS Naturals
VARIABLE x
\* The cfg replaces Nat by Few, but after it has loaded the module for _POSSIBLE TLC binds
\* the Java definitions of every module again, so 3 is in Nat and P is witnessed.
Init == x = 0
Next == x < 4 /\ x' = x + 1
Few == 0..2
P == x \in Nat /\ x = 3
====
