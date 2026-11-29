---- MODULE symmetry_typed_model_values ----
\* Typed model values under symmetry: a record field holds one of them or an integer, and
\* comparing a typed model value with an integer fails.
EXTENDS TLC
CONSTANT P
VARIABLE s
Sym == Permutations(P)
Init == s = {}
Next == \/ s = {} /\ \E p \in P : s' = {[f |-> p]}
        \/ s # {} /\ s' = s \cup {[f |-> 1]}
====
