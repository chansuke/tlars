---- MODULE coverage_let_context ----
\* The symbols a LET's context can hold: functions, instances with and without parameters,
\* instances inside the instantiated module, and its theorems and recursive operators. TLC
\* finds no counter for an operator passed to a theorem's definition, and says so.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == /\ x < 4
        /\ LET M == INSTANCE coverage_let_context_LibA WITH size <- 2 + 1, slot <- x
               f[i \in 0..3] == i + 1
           IN x' = f[x % 4] + M!Zero
Inv == x < 9 /\ LET M(k) == INSTANCE coverage_let_context_LibA WITH size <- k + 1, slot <- x
                IN M(1)!Limit > 0 /\ M(2)!Even
Nest == \A j \in 0..1 : LET N == INSTANCE coverage_let_context_LibB WITH top <- x
                        IN N!Deep /\ N!Low /\ x >= j - 1
====
