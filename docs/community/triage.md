# Triage and community metrics

Private pre-production triage uses labels from <code>.github/labels.yml</code>:
<code>good first issue</code>, <code>help wanted</code>,
<code>status/needs-triage</code>, <code>status/needs-info</code>,
<code>status/blocked</code>, <code>status/waiting-on-author</code>,
<code>status/ready-for-review</code>, <code>size/_</code>,
<code>priority/_</code>, <code>area/\*</code> and <code>bug</code>/
<code>enhancement</code>.

## Cadence and ownership

- Weekly triage review by the triage rotation maintainer; monthly primary
  rotation recorded in MAINTAINERS.md. Owner is fallback and final authority.
- Apply area/priority/size labels; route security reports to SECURITY.md and
  never discuss exploit details in issues.
- Proposed targets (owner sign-off pending): acknowledge within 2 business
  days, initial triage within 5 business days, review within 5 business days.
- Track time-to-acknowledge, time-to-triage, time-to-review, stale/blocked
  counts and response outcomes in the private triage log; post-launch
  retrospective records metrics and follow-up actions. No public status page or
  public issue tracker is enabled while private.
