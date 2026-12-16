import {
  chipBaseClass,
  dangerChipClass,
  neutralChipClass,
  successChipClass,
  warningChipClass,
} from '../panels/fieldStyles'
import type {
  ConsultStatus,
  PartnerVerdict,
  RiskSeverity,
} from './types'

export function verdictChipClass(verdict: PartnerVerdict | null): string {
  switch (verdict) {
    case 'approve':
      return successChipClass
    case 'reject':
      return dangerChipClass
    case 'conditional':
      return warningChipClass
    case 'insufficient_info':
    case null:
      return neutralChipClass
  }
}

export function severityChipClass(severity: RiskSeverity): string {
  switch (severity) {
    case 'low':
      return neutralChipClass
    case 'medium':
      return warningChipClass
    case 'high':
      return dangerChipClass
  }
}

export function statusChipClass(status: ConsultStatus): string {
  switch (status) {
    case 'ok':
      return successChipClass
    case 'budget_exhausted':
      return warningChipClass
    case 'timeout':
    case 'unavailable':
    case 'invalid_output':
    case 'cancelled':
      return dangerChipClass
  }
}

export function riskBorderClass(severity: RiskSeverity): string {
  switch (severity) {
    case 'low':
      return 'border-l-border'
    case 'medium':
      return 'border-l-warning'
    case 'high':
      return 'border-l-destructive'
  }
}

/** Shared badge base used with verdict/severity/status chips. */
export const badgeClass = chipBaseClass
