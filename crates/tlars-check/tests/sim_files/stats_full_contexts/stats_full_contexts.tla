---- MODULE stats_full_contexts ----
\* Each context of `Move` is a cluster of its own, labelled with `Context.toString()`:
\* the `\E` bindings and the operator's parameters, innermost first. The two initial
\* predicates of the specification are two vertices.
EXTENDS Naturals
CONSTANT Procs
VARIABLES x, y
InitX == x = 0
InitY == y \in {"a", "b"}
Move(p, q) == x' = p + q /\ UNCHANGED y
Flip == y' = (IF y = "a" THEN "b" ELSE "a") /\ UNCHANGED x
Next == (\E p \in Procs, q \in {10} : Move(p, q)) \/ Flip
Spec == InitX /\ InitY /\ [][Next]_<<x, y>>
====
