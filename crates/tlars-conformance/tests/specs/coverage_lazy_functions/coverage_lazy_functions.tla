---- MODULE coverage_lazy_functions ----
\* The body of a function kept lazy counts where the function was built, not where it is
\* applied: sq through the operator argument f, and t through a LET. TLC's copy of a lazy
\* function under EXCEPT has no cost model, so the body of e counts nowhere.
EXTENDS Naturals
VARIABLE x
RECURSIVE Sum(_, _)
Sum(f, S) == IF S = {} THEN 0
             ELSE LET i == CHOOSE i \in S : TRUE
                  IN f[i] + Sum(f, S \ {i})
sq[i \in 0..3] == CASE i = 0 -> x
                    [] OTHER -> i * i
fact[n \in 0..4] == IF n = 0 THEN 1 ELSE n * fact[n - 1]
Init == x = 0
A == x' = (x + Sum(sq, {1, 2, 3})) % 5
B == LET t == [i \in Nat |-> i + x]
         e == [t EXCEPT ![1] = 7]
     IN x' = (t[2] + e[1] + e[3] + Sum(fact, {2, 3})) % 5
Next == A \/ B
Inv == sq[0] = x /\ sq[2] = 4
====
