---- MODULE coverage_constructs ----
\* Coverage counts through operator applications, LET, CASE with OTHER, EXCEPT, records,
\* functions built over a set, set difference, UNION, UNCHANGED of a tuple, ENABLED in an
\* invariant, and the state and action constraints. C is never enabled.
EXTENDS Naturals
VARIABLES x, y, f
vars == <<x, y, f>>
S == {1, 2, 3}
Inc(n) == n + 1
Init == /\ x = 0
        /\ y \in {"a", "b"}
        /\ f = [i \in S |-> 0]
A == /\ x < 3
     /\ x' = Inc(x)
     /\ f' = [f EXCEPT ![1] = x]
     /\ UNCHANGED y
B == /\ x = 3
     /\ \E s \in (S \ {x}) : x' = s - 1
     /\ y' = CASE x = 0 -> "a" [] x = 1 -> "b" [] OTHER -> y
     /\ UNCHANGED <<f>>
C == LET t == <<x, y>> IN /\ t[1] > 5
                          /\ UNCHANGED vars
Next == A \/ B \/ C
Inv == /\ x \in 0..5
       /\ f[1] \in UNION {{0, 1}, {2, 3}}
       /\ [a |-> x, b |-> y].a = x
       /\ (ENABLED A) \/ x >= 3
Constr == x \in S \cup {0, 4}
ActConstr == x' <= 4
====
