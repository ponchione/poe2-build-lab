# M0 In-Game `.build` Spike Fixtures (Q1–Q5)

Copy these three `.build` files into your Windows PoE 2 BuildPlanner directory (typically `Documents\My Games\Path of Exile 2\BuildPlanner\`) whenever you launch PoE 2, then note what happens:

1. **`01_level_interval_and_overrides.build`** (Shadow / Assassin)
   - **Q1:** Does the in-game planner filter/highlight `[1, 20]` vs `[21, 100]` passives, supports, and weapon notes by your character level?
   - **Q2:** On Shadow's starting cluster, do the base IDs (`attack_speed25` / `attack_speed27`) light up, or does the override ID (`shadow_class_start5`) light up?
2. **`02_weapon_sets_and_set3.build`** (Duelist / Master at Arms)
   - **Q3:** Does `weapon_set: 3` render, get ignored, or fail to load?
   - **Q5:** *(In-game passive tree check)* Can quest weapon-set passive points be spent as ordinary (Set 0) passive points?
3. **`03_unknown_id_and_no_class_start.build`** (Shadow / Assassin)
   - **Q4:** Does one unknown passive ID (`poe2lab_spike_unknown_node_id`) reject the whole file or get skipped? Does omitting the class-start entry (`six704`) work cleanly?
