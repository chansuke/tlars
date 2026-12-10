---- MODULE continue_last_error_wins ----
\* Under -continue every error is recorded over the last one: the invariant that fails to
\* evaluate is reported, then doNextFailed records its exception again under the exception's
\* own code, which ends the run. The failing state is never expanded, so Assert never fails.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == Assert(x < 2, "too far") /\ x' = x + 1
Inv == x # 1 \/ 1 \div 0 = 0
====
