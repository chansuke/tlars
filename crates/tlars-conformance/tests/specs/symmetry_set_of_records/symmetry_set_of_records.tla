---- MODULE symmetry_set_of_records ----
\* A set of records under two symmetry sets, the shape FastPaxos keeps its messages in:
\* records with different field names, untyped model values next to integers in one field,
\* strings, tuples and a nested record. The set is compared with the smallest state
\* without building each permutation, and a later variable decides when the sets agree.
EXTENDS Integers, FiniteSets, TLC
CONSTANTS P, V
VARIABLES msgs, round, last
Sym == Permutations(P) \cup Permutations(V)
Init == msgs = {} /\ round = 0 /\ last = "none"
Send(m) == /\ msgs' = msgs \cup {m} /\ round' = round
           /\ last' = IF "who" \in DOMAIN m THEN m.who ELSE last
Next ==
  \/ \E p \in P : Send([type |-> "join", who |-> p])
  \/ \E p \in P, v \in V : Send([type |-> "vote", who |-> p, val |-> v, at |-> <<round, p>>])
  \/ \E p \in P : Send([type |-> "vote", who |-> p, val |-> -1, at |-> <<round, p>>])
  \/ \E p \in P : Send([type |-> "skip", who |-> p, val |-> "none"])
  \/ \E v \in V : Send([type |-> "pick", val |-> [by |-> v, n |-> round]])
  \/ round < 1 /\ round' = round + 1 /\ UNCHANGED <<msgs, last>>
Small == Cardinality(msgs) <= 3
Done == ~(\E m \in msgs : m.type = "pick" /\ Cardinality(msgs) = 3 /\ round = 1)
====
