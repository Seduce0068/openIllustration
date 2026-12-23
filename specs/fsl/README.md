---
type: Reference
title: "OpenIllustration FSL Formal Specifications"
description: "FSL 5 formal specifications for JPYC settlement (ADR-0003) and moderation voting/finalization (ADR-0004)."
tags:
  - fsl
  - formal-verification
  - jpyc
  - moderation
generated:
  by: "gemini-task"
  at: "2026-12-23T16:28:00+09:00"
status: "draft"
---

## Overview

This directory holds formal specifications written in
[FSL (fsl-lang/fsl)](https://gitlab.com/fsl-lang/fsl) (`fslc` 5.5.0+) for the
core state machines of OpenIllustration:

- `jpyc_settlement.fsl`: JPYC payment order state machine grounded in
  [ADR-0003](../../docs/adr/ADR-0003-jpyc-settlement.md) (wallet binding,
  reorg rollback to `Detected`, 2-of-3 RPC quorum, and fail-closed `Mismatch` /
  `Failed` / `Expired` states).
- `moderation_procedure.fsl`: moderation voting and deadline finalization model
  grounded in [ADR-0004](../../docs/adr/ADR-0004-moderation-procedure.md)
  (JPKI/non-banned/non-author eligibility, 7-day deadline gate, 3-vote quorum,
  and tie-to-`Rejected` safety rule).

## Verification Commands

Run on a host with `fslc` 5.5.0+ installed (Linux x86_64 requires glibc 2.39+):

```bash
fslc check specs/fsl/jpyc_settlement.fsl
fslc verify specs/fsl/jpyc_settlement.fsl --depth 8 --vacuity error
fslc verify specs/fsl/jpyc_settlement.fsl --engine induction
fslc mutate specs/fsl/jpyc_settlement.fsl

fslc check specs/fsl/moderation_procedure.fsl
fslc verify specs/fsl/moderation_procedure.fsl --depth 8 --vacuity error
fslc verify specs/fsl/moderation_procedure.fsl --engine induction
fslc mutate specs/fsl/moderation_procedure.fsl
```
