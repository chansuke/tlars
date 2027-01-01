---- MODULE coverage_let_context_LibB ----
EXTENDS Naturals
VARIABLE top
A == INSTANCE coverage_let_context_LibA WITH size <- 2, slot <- top
THEOREM Low == A!Limit > 0
LEMMA Lone == top + 1 > top
Deep == LET B == INSTANCE coverage_let_context_LibA WITH size <- 3, slot <- top IN B!Limit > 0 /\ B!Bounded
====
