---- MODULE rlaction_reward_trace_modules ----
\* `sched=rlaction` keys the Q-values by the action that reached a state, and gives an
\* action that has no successor the learning rate's share of the `_RL_REWARD` of the step
\* that reached the state. Every action is enabled in the initial state, which has no
\* predecessor to score.
EXTENDS Integers
VARIABLE x
Init == x = 0
A == x < 5 /\ x' = x + 1
B == x # 3 /\ x' = (x + 5) % 7
C == x' = (x + 3) % 7
Next == A \/ B \/ C
Reward == x' - x
====
