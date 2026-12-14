export const MILESTONES_ORDER = [
  'act1',
  'act2',
  'act3',
  'act4',
  'act5',
  'act6',
  'early-maps',
  'endgame',
];

export const MILESTONE_LABELS = {
  act1: 'Act 1',
  act2: 'Act 2',
  act3: 'Act 3',
  act4: 'Act 4',
  act5: 'Act 5',
  act6: 'Act 6',
  'early-maps': 'Early Maps',
  endgame: 'Endgame',
};

export const MILESTONE_SHORT_LABELS = {
  act1: 'A1',
  act2: 'A2',
  act3: 'A3',
  act4: 'A4',
  act5: 'A5',
  act6: 'A6',
  'early-maps': 'Maps',
  endgame: 'End',
};

const PASS4_FLOORS = {
  balanced: {
    act1: { phys: 250, elem: 350, chaos: 200, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 550, elem: 850, chaos: 400, elem_res: 20, chaos_res: -75, overcap: 0, recovery_pct: 0 },
    act3: { phys: 900, elem: 1500, chaos: 700, elem_res: 35, chaos_res: -50, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1500, elem: 2800, chaos: 1100, elem_res: 50, chaos_res: -30, overcap: 0, recovery_pct: 0 },
    act5: { phys: 2000, elem: 4000, chaos: 1500, elem_res: 60, chaos_res: -15, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2500, elem: 5000, chaos: 1800, elem_res: 70, chaos_res: 0, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 4500, elem: 10000, chaos: 3500, elem_res: 75, chaos_res: 25, overcap: 0, recovery_pct: 10 },
    endgame: { phys: 8000, elem: 20000, chaos: 8000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 15 },
  },
  relaxed: {
    act1: { phys: 300, elem: 450, chaos: 250, elem_res: 10, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 650, elem: 1100, chaos: 500, elem_res: 25, chaos_res: -65, overcap: 0, recovery_pct: 0 },
    act3: { phys: 1100, elem: 1900, chaos: 900, elem_res: 45, chaos_res: -30, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1800, elem: 3400, chaos: 1400, elem_res: 55, chaos_res: -15, overcap: 0, recovery_pct: 0 },
    act5: { phys: 2500, elem: 4800, chaos: 1800, elem_res: 65, chaos_res: 0, overcap: 0, recovery_pct: 0 },
    act6: { phys: 3000, elem: 6000, chaos: 2200, elem_res: 72, chaos_res: 10, overcap: 0, recovery_pct: 5 },
    'early-maps': { phys: 5500, elem: 12500, chaos: 4500, elem_res: 75, chaos_res: 40, overcap: 15, recovery_pct: 12 },
    endgame: { phys: 10000, elem: 25000, chaos: 12000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 18 },
  },
  active: {
    act1: { phys: 200, elem: 300, chaos: 150, elem_res: 0, chaos_res: -100, overcap: 0, recovery_pct: 0 },
    act2: { phys: 450, elem: 700, chaos: 350, elem_res: 15, chaos_res: -80, overcap: 0, recovery_pct: 0 },
    act3: { phys: 750, elem: 1250, chaos: 600, elem_res: 30, chaos_res: -60, overcap: 0, recovery_pct: 0 },
    act4: { phys: 1250, elem: 2300, chaos: 950, elem_res: 45, chaos_res: -40, overcap: 0, recovery_pct: 0 },
    act5: { phys: 1650, elem: 3300, chaos: 1250, elem_res: 55, chaos_res: -25, overcap: 0, recovery_pct: 0 },
    act6: { phys: 2000, elem: 4200, chaos: 1500, elem_res: 65, chaos_res: -10, overcap: 0, recovery_pct: 0 },
    'early-maps': { phys: 3800, elem: 8500, chaos: 3000, elem_res: 75, chaos_res: 15, overcap: 0, recovery_pct: 8 },
    endgame: { phys: 6000, elem: 18000, chaos: 7000, elem_res: 75, chaos_res: 75, overcap: 30, recovery_pct: 12 },
  },
};

export function getFallbackFloors(profile = 'balanced', milestone = 'endgame') {
  const p = PASS4_FLOORS[profile] || PASS4_FLOORS.balanced;
  return p[milestone] || p.endgame;
}
