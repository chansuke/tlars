---- MODULE random_constants ----
\* The definitions evaluated at start-up draw from one stream, and so does the set that splits
\* Next into actions. The workers start streams of their own.
EXTENDS Naturals, TLC
VARIABLES x, s
First == RandomElement(1..99)
Second == RandomElement(1..99)
Init == x = First /\ s = <<First, Second>>
Add(i) == x < 400 /\ x' = x + i /\ s' = <<i, RandomElement(1..99)>>
Next == \E i \in {RandomElement(1..50), RandomElement(51..99)} : Add(i)
Small == x < 300
====
