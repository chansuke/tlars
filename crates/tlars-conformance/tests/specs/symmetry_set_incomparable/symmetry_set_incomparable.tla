---- MODULE symmetry_set_incomparable ----
\* A set whose elements cannot all be compared: an integer next to a string fails the
\* comparison the symmetry reduction makes, as TLC's own path through it does.
EXTENDS TLC
CONSTANT P
VARIABLE s
Sym == Permutations(P)
Init == s = {}
Next == \/ s = {} /\ \E p \in P : s' = {p, 1}
        \/ s # {} /\ s' = s \cup {"x"}
====
