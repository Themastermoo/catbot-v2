# approval-desk

**Job:** puts a bot's questions to the person and wakes the turn that waits for the answer.

**Provides:** `approval.ask/v1` (`turn_port::ApprovalAskPort`). **Needs:** `approval.rules/v1`
(`approval_port::ApprovalRulesPort`: saved rules and the audit log) and `DeskEvents` from the host.

- A saved rule ("Always", or "for this turn") answers before the person is asked. A question with
  choices always goes to the person.
- `showing_each_time`: the host names questions that no rule answers, such as each email. A wider yes
  to one of those counts once.
- The answer is Deny when the turn stops, its question is dropped, the host closes, or a yes
  cannot be written to the audit log.
- Every answer is one line in the audit log.

**Tables:** none. Open questions live in memory; a restart ends their turns too.

**To remove it:** give the runner `turn_port::DenyAll` instead; every step that needs a yes is refused.
