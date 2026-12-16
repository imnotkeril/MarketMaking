DROP VIEW IF EXISTS lab_trial_counts;
DROP VIEW IF EXISTS lab_trials;
DROP TABLE IF EXISTS lab_results;
DROP TABLE IF EXISTS lab_runs;
DROP TABLE IF EXISTS lab_hypotheses;
DROP FUNCTION IF EXISTS lab_runs_append_only_guard();
DROP FUNCTION IF EXISTS lab_hypothesis_frozen_guard();
