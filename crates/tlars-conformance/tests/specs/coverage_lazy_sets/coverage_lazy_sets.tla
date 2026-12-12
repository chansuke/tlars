---- MODULE coverage_lazy_sets ----
\* Coverage counts of the sets TLC keeps lazy: enumerating them in their own order (x' \in S
\* and Init's x \in S), in normalised order (\E, CHOOSE), converting them (Cardinality,
\* equality), and testing membership. The elements of a product carry the product's model,
\* which the conversions of a tuple or a record count into.
EXTENDS Naturals, FiniteSets
VARIABLES x, y
S == {1, 2}
T == {"a", "b"}
Pred == {s \in SUBSET S : Cardinality(s) = 1}
Un == UNION {SUBSET S, {{3}}}
Cup == (SUBSET S) \cup {{4}}
Cap == (SUBSET S) \cap (SUBSET {1})
Diff == (SUBSET S) \ {{}}
Init == /\ x \in [S -> {0, 1}]
        /\ y \in SUBSET S
A == /\ x' \in [S -> {0, 1}]
     /\ y' \in Pred
B == /\ \E r \in [a : S, b : T] : r.a = 1 /\ x' = [i \in S |-> r.a - 1]
     /\ y' \in Un
C == /\ \E t \in S \X T : t[1] = 2 /\ x' = [i \in S |-> t[1] - 2]
     /\ y' \in Cup
D == /\ x' = CHOOSE f \in [1..2 -> {0, 1}] : f[1] = 1 /\ f[2] = 0
     /\ y' \in Cap \cup Diff
E == /\ x' \in [{} -> S] \cup [S -> {0}]
     /\ y' = CHOOSE s \in {u \in SUBSET S : 2 \notin u} : 1 \in s
Next == A \/ B \/ C \/ D \/ E
Inv == /\ x \in [S -> {0, 1}] \cup [{} -> S]
       /\ y \in Un \cup Cup
       /\ y \in Pred \/ Cardinality(y) # 1 \/ y \in {{3}, {4}}
       /\ Cardinality([S -> {0, 1}]) = 4
       /\ <<1, "a">> \in S \X T
       /\ Cardinality(Un) = 5
       /\ Cup # Diff
       /\ \A t \in S \X T : DOMAIN t = 1..2
       /\ \A r \in [a : S, b : T] : DOMAIN r = {"a", "b"}
       /\ \E f \in [1..2 -> {0, 1}] : DOMAIN f = 1..2 /\ f[1] + f[2] = 2
====
