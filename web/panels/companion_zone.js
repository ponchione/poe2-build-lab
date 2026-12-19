import { MILESTONE_LABELS } from '../milestones.js';
import { formatQuestZoneToast } from './copilot_quests.js';

export const LIVE_ZONE_TAG_LABELS = Object.freeze({
  pinnacle: 'Pinnacle',
  trial_sekhemas: 'Sekhemas',
  trial_chaos: 'Chaos',
  conqueror: 'Conqueror',
  map: 'Map',
  hideout: 'Hideout',
});

export function formatLiveZonePill(zone) {
  if (!zone) return null;
  const label = String(zone.area_name || zone.area_id || '').trim();
  if (!label) return null;
  const tag = LIVE_ZONE_TAG_LABELS[String(zone.zone_tag || '').toLowerCase()] || '';
  const levelPart = zone.area_level != null && Number(zone.area_level) > 0 ? `Lv ${zone.area_level}` : '';
  const parts = [label];
  if (levelPart) parts.push(levelPart);
  if (tag) parts.push(tag);
  const titleParts = [label];
  if (zone.act) titleParts.push(`Act ${zone.act}`);
  if (levelPart) titleParts.push(levelPart);
  if (zone.area_id && zone.area_id !== label) titleParts.push(zone.area_id);
  if (zone.loading_duration_ms != null) {
    titleParts.push(`Load ${(Number(zone.loading_duration_ms) / 1000).toFixed(2)}s`);
  }
  return {
    text: parts.join(' · '),
    title: titleParts.join(' · '),
    tone: tag === 'Pinnacle' || tag === 'Conqueror' ? 'gold' : tag === 'Hideout' || zone.is_town ? 'neutral' : 'info',
  };
}

export function createCompanionZoneCoordinator({
  headerPanel,
  copilotPanel,
  appState,
  showToast,
  onSwitchMilestone,
  setWorkbenchTab,
} = {}) {
  let lastPromptedMilestone = '';
  let lastZoneState = null;
  let lastQuestAlert = null;

  function pushToPanels() {
    headerPanel?.setCurrentZone?.(lastZoneState);
    copilotPanel?.setZoneContext?.({
      currentZone: lastZoneState,
      activeQuestZone: lastQuestAlert,
    });
  }

  return {
    syncFromCompanionState(status) {
      lastZoneState = status?.current_zone || null;
      lastQuestAlert = status?.active_quest_zone || null;
      pushToPanels();
    },
    handleZoneEntered(zone) {
      lastZoneState = zone || null;
      if (lastQuestAlert && lastQuestAlert.area_id !== zone?.area_id) {
        lastQuestAlert = null;
      }
      pushToPanels();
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
      lastQuestAlert = alert || null;
      pushToPanels();
      const msg = formatQuestZoneToast(alert);
      if (msg) {
        showToast?.(msg, 'good', {
          label: 'View',
          onClick: () => {
            setWorkbenchTab?.('copilot');
            copilotPanel?.openQuestChecklist?.();
          },
        });
      }
    },
  };
}
