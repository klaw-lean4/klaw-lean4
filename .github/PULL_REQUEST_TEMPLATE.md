## 1. Issue & Mission
- Issue: Closes #
- Mission Track: M0 | M1 | M2 | M3 | M4

## 2. 30s Human Review Brief
- What changed (1–2 lines):
- Key risk / trade-off (1–2 lines):
- Focus review on (file/line):

## 3. Spec Impact
- None

## 4. Silent-Bug Checklist
- [ ] INV-01 single-schema preserved
- [ ] INV-02 article/paragraph/item/mok & amount/duration units preserved
- [ ] INV-03 no vacuous pass (no 0-row comparison, self-cache comparison, or empty-input pass)
- [ ] INV-04~05 envelope immutability & no proviso/addendum/deleted/expiry context shadowing or leak
- [ ] INV-06 determinism (timezone, ordering, calendar validity) verified
- [ ] INV-10 negative and positive control test pair included

## 5. Verification Evidence
- Commands run:
- Summary of results:

## 6. Security / Mention Clean
- [ ] No secrets, OC keys, or raw law XML dumps
- [ ] No private server IPs, internal infrastructure paths, or private hostnames/ports
- [ ] No unnecessary `@mention` spam
