export const CORE_SPRITE_ATLASES = [
  'background',
  'group-background',
  'frame',
  'skills',
  'skills-disabled',
  'mastery-effect-active',
  'mastery-effect-disabled',
  'jewel',
];

export const ATTRIBUTE_ICON_PATHS = {
  str: 'Art/2DArt/SkillIcons/passives/plusstrength.png',
  dex: 'Art/2DArt/SkillIcons/passives/plusdexterity.png',
  int: 'Art/2DArt/SkillIcons/passives/plusintelligence.png',
};

export function resolveNodeSpriteDimensions(node) {
  if (!node) return { iconRadius: 37, frameRadius: 54 };
  if (node.kind === 'class_start') return { iconRadius: 0, frameRadius: 48 };
  if (node.kind === 'asc_start') return { iconRadius: 0, frameRadius: 50 };
  if (node.kind === 'keystone') return { iconRadius: 82, frameRadius: 120 };
  if (node.kind === 'jewel') {
    return node.ascendancy_id
      ? { iconRadius: 0, frameRadius: 80 }
      : { iconRadius: 0, frameRadius: 76 };
  }
  if (node.ascendancy_id) {
    if (node.kind === 'small' || node.kind === 'attribute') {
      return { iconRadius: 37, frameRadius: 80 };
    }
    return { iconRadius: 54, frameRadius: 100 };
  }
  if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
    return { iconRadius: 54, frameRadius: 80 };
  }
  return { iconRadius: 37, frameRadius: 54 };
}

export function resolveNodeFrameKey(node, visualState = 'unalloc') {
  if (!node) return 'frame:PSSkillFrame';
  const suffix =
    visualState === 'alloc'
      ? 'Allocated'
      : visualState === 'path'
        ? 'CanAllocate'
        : 'Unallocated';

  if (node.kind === 'class_start') return null;
  if (node.kind === 'asc_start') return 'frame:AscendancyStartNode';
  if (node.kind === 'keystone') return `frame:KeystoneFrame${suffix}`;
  if (node.kind === 'jewel') {
    if (node.ascendancy_id) {
      if (visualState === 'alloc') return 'frame:JewelSocketAltActive';
      if (visualState === 'path') return 'frame:JewelSocketAltCanAllocate';
      return 'frame:JewelSocketAltNormal';
    }
    return `frame:JewelFrame${suffix}`;
  }
  if (node.ascendancy_id) {
    if (node.kind === 'choice' || node.kind === 'variant') {
      return `frame:AscendancyFrameMultichoice${suffix}`;
    }
    if (node.kind === 'notable' || node.kind === 'choice_option') {
      return `frame:AscendancyFrameNotable${suffix}`;
    }
    return `frame:AscendancyFrameNormal${suffix}`;
  }
  if (node.is_blighted) {
    return `frame:BlightedNotableFrame${suffix}`;
  }
  if (node.is_oracle) {
    if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
      return `frame:OracleFrameNotable${suffix}`;
    }
    return `frame:OracleFrame${suffix}`;
  }
  if (node.kind === 'notable' || node.kind === 'variant' || node.kind === 'choice') {
    return `frame:NotableFrame${suffix}`;
  }
  if (visualState === 'alloc') return 'frame:PSSkillFrameActive';
  if (visualState === 'path') return 'frame:PSSkillFrameHighlighted';
  return 'frame:PSSkillFrame';
}

export function resolveNodeIconPath(node, allocInfo = null) {
  if (!node) return null;
  if (node.kind === 'attribute' && allocInfo?.attributeChoice) {
    const attrIcon = ATTRIBUTE_ICON_PATHS[allocInfo.attributeChoice];
    if (attrIcon) return attrIcon;
  }
  if (
    node.kind === 'variant' &&
    allocInfo?.variantEffectId != null &&
    Array.isArray(node.variant_effects)
  ) {
    const matched = node.variant_effects.find(
      (eff) => Number(eff.effect_id) === Number(allocInfo.variantEffectId) && eff.icon
    );
    if (matched) return matched.icon;
  }
  return node.icon || null;
}

export function resolveSkillSpriteLookupKeys(node, iconPath, isActive = false) {
  if (!iconPath) return [];
  const state = isActive ? 'Active' : 'Inactive';
  if (node?.kind === 'keystone') {
    return [`keystone${state}:${iconPath}`, `notable${state}:${iconPath}`, `normal${state}:${iconPath}`];
  }
  if (
    node?.kind === 'notable' ||
    node?.kind === 'variant' ||
    node?.kind === 'choice' ||
    node?.kind === 'choice_option'
  ) {
    return [`notable${state}:${iconPath}`, `normal${state}:${iconPath}`, `keystone${state}:${iconPath}`];
  }
  return [`normal${state}:${iconPath}`, `notable${state}:${iconPath}`, `keystone${state}:${iconPath}`];
}

export function computeMainCircleAngle(startNode, centerX = 0, centerY = 0) {
  if (!startNode || !Number.isFinite(startNode.x) || !Number.isFinite(startNode.y)) {
    return 0;
  }
  return Math.PI / 2 + Math.atan2(startNode.y - centerY, startNode.x - centerX);
}

export function filterVisibleAscendancyPlates(plates, activeAscendancyId = '') {
  if (!Array.isArray(plates)) return [];
  const active = activeAscendancyId || '';
  return plates.filter((plate) => {
    if (!plate) return false;
    if (plate.replaced_by && plate.replaced_by === active) return false;
    if (plate.replaces && plate.ascendancy_id !== active) return false;
    return true;
  });
}

export function collectRequiredAtlasNames(geometry, { isOffline = false, offlineAssets = null } = {}) {
  const names = new Set(CORE_SPRITE_ATLASES);
  const centerAtlas = geometry?.backgrounds?.center?.atlas;
  if (centerAtlas) names.add(centerAtlas);

  if (isOffline && offlineAssets?.manifests) {
    for (const key of Object.keys(offlineAssets.manifests)) {
      names.add(key);
    }
  } else if (!isOffline && Array.isArray(geometry?.backgrounds?.ascendancies)) {
    for (const plate of geometry.backgrounds.ascendancies) {
      if (plate?.atlas) names.add(plate.atlas);
    }
  }
  return Array.from(names);
}

export function hitTestSpriteNode(nodes, wx, wy, scale = 0.08, spritesReady = false) {
  let best = null;
  let bestDist = Infinity;
  const minHitPx = 10 / Math.max(0.01, scale);
  for (const node of nodes) {
    if (!Number.isFinite(node.x) || !Number.isFinite(node.y)) continue;
    const baseR = spritesReady ? resolveNodeSpriteDimensions(node).frameRadius : 24;
    const hitR = Math.max(baseR * 1.08, minHitPx);
    const d = Math.hypot(wx - node.x, wy - node.y);
    if (d <= hitR && d < bestDist) {
      bestDist = d;
      best = node;
    }
  }
  return best;
}
