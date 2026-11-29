---- MODULE symmetry_record_field_incomparable ----
\* Records whose `val` field holds an integer in one and a string in another: comparing
\* them fails inside the symmetry reduction, with the records on the fingerprint stack.
EXTENDS Integers, FiniteSets, TLC
CONSTANTS P, V
VARIABLES msgs, round
Sym == Permutations(P) \cup Permutations(V)
Init == msgs = {} /\ round = 0
Send(m) == msgs' = msgs \cup {m} /\ round' = round
Next ==
  \/ \E p \in P : Send([type |-> "join", who |-> p])
  \/ \E p \in P, v \in V : Send([type |-> "vote", who |-> p, val |-> v, at |-> <<round, p>>])
  \/ \E p \in P : Send([type |-> "vote", who |-> p, val |-> -1, at |-> <<round, p>>])
  \/ \E p \in P : Send([type |-> "vote", who |-> p, val |-> "none", at |-> <<round, p>>])
  \/ \E v \in V : Send([type |-> "pick", val |-> [by |-> v, n |-> round]])
  \/ round < 1 /\ round' = round + 1 /\ msgs' = msgs
Small == Cardinality(msgs) <= 3
Done == ~(\E m \in msgs : m.type = "pick" /\ Cardinality(msgs) = 3 /\ round = 1)
====
