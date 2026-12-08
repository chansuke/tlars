---- MODULE simulate_sched_rl_wins ----
\* Each `sched=` sets the system property of its scheduler, and `rl` is asked first, so it
\* wins whichever comes last.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0 /\ PrintT(TLCGet("config").sched)
Next == x' = (x + 1) % 3
====
