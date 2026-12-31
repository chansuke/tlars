---- MODULE inv_native_rebound ----
EXTENDS Naturals
VARIABLE x
\* As possible_native_rebound, for -inv: once TLC has generated the module that holds the
\* expression it binds the Java definitions of every module again, so the cfg's Few no longer
\* replaces Nat, in the expression and in InNat alike.
Init == x = 0
Next == x < 4 /\ x' = x + 1
Few == 0..2
InNat == x \in Nat
====
