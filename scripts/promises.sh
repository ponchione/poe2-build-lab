#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

verify_dir="$(git rev-parse --path-format=absolute --git-common-dir)/poe2-verify"
mkdir -p "$verify_dir"
logs="$(mktemp -d "$verify_dir/promises.XXXXXX")"
trap 'rm -rf "$logs"' EXIT

require_passed() {
    local log="$1"
    shift
    local name
    for name in "$@"; do
        if ! grep -Eq "^test ${name} \.\.\. ok$" "$log"; then
            echo "promise did not pass (missing, failed, or ignored): $name" >&2
            return 1
        fi
    done
}

run_cargo_promises() {
    local target="$1"
    shift
    local names=("$@")
    local log="$logs/${target}.log"
    local args=()
    local name
    for name in "${names[@]}"; do
        args+=("$name")
    done
    if ! cargo test --test "$target" -- --exact "${args[@]}" > "$log" 2>&1; then
        cat "$log" >&2
        return 1
    fi
    require_passed "$log" "${names[@]}"
}

step_runtime() {
    run_cargo_promises milestone0_tests \
        doctor_reports_healthy_and_vendor_clean_before_and_after || return 1
    run_cargo_promises milestone1_tests \
        m1_parity_embedded_player_stats_and_regression_snapshots \
        m1_round_trip_buildspec_xml_worker_savedb_is_identity_on_fixtures \
        m1_echo_silent_failures_return_applied_state_mismatch \
        m1_recovery_forced_lua_error_poisons_and_recovers_cleanly || return 1
    run_cargo_promises pob_bridge_tests \
        regression_c1_eval_and_delta_weapon_set_full_dps_matches_native_ws2 \
        regression_c2_worker_verifies_skill_groups_and_skill_id_only_granted_skills \
        regression_c3_delta_time_lost_radius_jewel_cache_isolation \
        regression_c4_delta_validation_error_does_not_leak_alloc_mode \
        regression_c5_supervisor_mutate_survives_poison_recovery_and_rejected_load || return 1
}

step_guardrails() {
    run_cargo_promises tree_legality_tests \
        m3_1_graph_invariant_exact_match_with_pob2_spec_linked \
        m3_1_planted_faults_rejected_with_specific_codes \
        m3_1_seeded_random_legal_trees_load_cleanly_in_pob2_worker || return 1
    run_cargo_promises guardrails_tests \
        clean_baseline_passes_all_six_passes_and_starter_gear_is_deterministic \
        planted_cheat_unclaimed_config_toggle_and_burst_separation \
        planted_cheat_negative_spirit_unmet_attributes_and_swap_drop \
        planted_cheat_glass_cannon_and_missing_ailment_answers \
        f7_regression_tests::f7_c7_eternal_youth_life_recharge_and_disabled_primary_skill_zero_dps \
        f7_regression_tests::f7_c8_shadow_passives_and_unresolved_core_mechanics_cannot_pass_verified \
        f7_regression_tests::f7_c10_m12_pass4_ailment_verification_ci_and_separate_life_es_regen \
        f7_regression_tests::m7_bug1_ci_life_cost_fatal_unconditional_in_pass5 \
        f7_regression_tests::m7_bug4_staged_channel_dps_inflation_diagnostic || return 1
    run_cargo_promises starter_gear_tests \
        c9_quarterstaff_warstaff_routes_to_weapon_attack_and_picks_clean_base \
        c9_spear_fallback_picks_highest_req_level_and_preserves_in_level_spears \
        c9_sceptre_routes_to_weapon_sceptre_with_spirit_minion_aura_and_attributes || return 1
}

step_optimizer() {
    run_cargo_promises optimizer_core_tests \
        test_m7_bug1_and_bug2_objective_matches_pass4_recovery_and_ci_life_cost \
        test_m7_bug1_greedy_fill_rejects_life_cost_nodes_on_ci_build \
        test_f10_c12_stage5_resist_cap_preservation_3ws_dualsplit_and_joint_attrs || return 1
    run_cargo_promises optimizer_tools_tests \
        weapon_set_split_pages_past_starved_window_and_rolls_back_unrefilled_dual_split \
        anoint_proposer_handles_utf8_enchant_and_clipboard_anoints_without_double_anointing || return 1
    run_cargo_promises milestone5_tests \
        test_optimize_refuses_engine_unverified_by_default \
        test_f10_c13_duelist1_ascendancy_enumeration_and_rule5b || return 1
}

step_surfaces() {
    run_cargo_promises export_tests \
        f11_h23_rejects_illegal_target_and_staged_trees_and_never_installs_illegal \
        share_code_round_trip_and_milestone_prefixes_verify_cleanly_in_pob2_worker || return 1
    run_cargo_promises copilot_tests \
        item_eval_helmet_upgrade_matches_tier_c_across_all_weapon_sets \
        death_log_recomputes_stale_active_to_relaxed_cache_and_rejects_milestone_mismatch || return 1
    run_cargo_promises watch_tests \
        watch_from_dir_deduplicates_skips_non_items_and_logs_jsonl || return 1
    run_cargo_promises mcp_tests \
        mcp_pob_tools_match_cli_json_and_reuse_single_supervisor || return 1
    run_cargo_promises ui_e2e_tests \
        full_ui_server_e2e_workflow \
        cli_ui_export_html_produces_valid_offline_bundle || return 1
    if ! node --test web/ui.test.mjs > "$logs/web_ui.log" 2>&1; then
        cat "$logs/web_ui.log" >&2
        return 1
    fi
}

step_scenarios() {
    run_cargo_promises scenarios_tests \
        scenario_matrix_tier_a_equals_tier_c_across_all_eight_archetypes \
        scenario_matrix_xml_round_trip_identity_across_all_eight_archetypes \
        scenario_matrix_optimizer_non_regression_and_guardrail_safety \
        scenario_matrix_guardrails_pass1_through_pass6_negative_checks \
        real_gameplay_items_fixture_bin_sweep \
        real_gameplay_deaths_fixture_bin_sweep || return 1
}

step_live_builds() {
    local found=0
    local char_file
    for char_file in builds/*/character.toml; do
        [[ -f "$char_file" ]] || continue
        if grep -Eq '^archived\s*=\s*true' "$char_file"; then
            continue
        fi
        local slug
        slug="$(basename "$(dirname "$char_file")")"
        found=1
        echo "  verifying live character: $slug" >&2
        cargo run --quiet -- check-tree --char "$slug" --json > "$logs/char_${slug}_tree.json" || return 1
        cargo run --quiet -- eval --char "$slug" --json > "$logs/char_${slug}_eval.json" || return 1
    done
    if ((found == 0)); then
        echo "  no active live characters under builds/; skipping live_builds" >&2
    fi
}

steps=("$@")
((${#steps[@]})) || steps=(runtime guardrails optimizer surfaces scenarios live_builds)
failed=()
for step in "${steps[@]}"; do
    echo "==> promises: $step" >&2
    started=$SECONDS
    if ( set -euo pipefail; "step_$step" ); then
        echo "==> promises: $step passed in $((SECONDS - started))s" >&2
    else
        echo "==> promises: $step FAILED after $((SECONDS - started))s" >&2
        failed+=("$step")
    fi
done

if ((${#failed[@]})); then
    echo "promises BROKEN: ${failed[*]}" >&2
    exit 1
fi
echo "promises kept: ${steps[*]}"
