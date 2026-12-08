---- MODULE rl_trace_modules ----
\* `sched=rl` learns from each behaviour which action to try first, so the behaviours the
\* trace modules record depend on the softmax over the Q-values, on the actions it marks
\* as disabled (`A` at 5 and 6, `B` at 0) and on the rewards it propagates back. No action
\* stutters, so `getTrace` keeps every state.
EXTENDS Naturals
VARIABLE x
Init == x = 0
A == x < 5 /\ x' = x + 1
B == x > 0 /\ x' = x - 1
C == x' = (x + 3) % 7
Next == A \/ B \/ C
====
