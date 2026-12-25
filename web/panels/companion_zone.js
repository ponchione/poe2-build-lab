import { describeZone } from '../companion_api.js';
import { MILESTONE_LABELS } from '../milestones.js';

export function formatLiveZonePill(zone) {
  const described = describeZone(zone);
  if (!described) return null;
  const { label, tag } = described;
  const level = Number(zone.area_level) > 0 ? `Lv ${zone.area_level}` : '';
  const titleParts = [
    label,
    zone.act ? `Act ${zone.act}` : '',
    level,
    zone.area_id === label ? '' : zone.area_id,
    zone.loading_duration_ms != null ? `Load ${(Number(zone.loading_duration_ms) / 1000).toFixed(2)}s` : '',
  ];
  return {
    text: [label, level, tag].filter(Boolean).join(' · '),
    title: titleParts.filter(Boolean).join(' · '),
    tone: tag === 'Pinnacle' || tag === 'Conqueror' ? 'gold' : tag === 'Hideout' || zone.is_town ? 'neutral' : 'info',
  };
}

export function formatQuestZoneToast(alert) {
  if (!alert || !Array.isArray(alert.rewards) || alert.rewards.length === 0) return '';
  const area = String(alert.area_name || alert.area_id || 'Zone').trim();
  const first = alert.rewards[0];
  const info = String(first.info || first.boss || first.id || 'Permanent Reward').trim();
  const stat = String(first.stat || '').trim();
  const extra = alert.rewards.length > 1 ? ` (+${alert.rewards.length - 1} more)` : '';
  const hint = alert.dialogue_hint ? ` · ${alert.dialogue_hint}` : '';
  return `Permanent Reward in ${area}: ${info}${stat ? ` (${stat})` : ''}${extra}${hint}`;
}

export function createCompanionZoneCoordinator({
  headerPanel,
  appState,
  showToast,
  onSwitchMilestone,
  onOpenTreeSteps,
} = {}) {
  let lastPromptedMilestone = '';

  return {
    syncFromCompanionState(status) {
      headerPanel?.setCurrentZone?.(status?.current_zone || null);
    },
    handleZoneEntered(zone) {
      headerPanel?.setCurrentZone?.(zone || null);
      const inferred = zone?.inferred_milestone;
      if (
        inferred &&
        !zone?.is_town &&
        inferred !== appState?.milestone &&
        inferred !== lastPromptedMilestone &&
        onSwitchMilestone
      ) {
        lastPromptedMilestone = inferred;
        const msLabel = MILESTONE_LABELS[inferred] || inferred;
        const area = String(zone.area_name || zone.area_id || 'new area').trim();
        showToast?.(`Entered ${area} (${msLabel})`, 'info', {
          label: `Switch to ${msLabel}`,
          onClick: () => onSwitchMilestone(inferred),
        });
      }
    },
    handleQuestZone(alert) {
      const msg = formatQuestZoneToast(alert);
      if (msg) showToast?.(msg, 'good', { label: 'View', onClick: onOpenTreeSteps });
    },
  };
}
