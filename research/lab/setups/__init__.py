"""Setup implementations of the event hypotheses (F4-11): `lab.setups.<id lower>.HYPOTHESIS` (`lab.run.hypothesis_impl`).

Built only from the F4-10 features (`lab.features`) and the registered yaml of the hypothesis; a parameter set that is not
in the registered grid has no code path here. `_perp.py` is the shared perps base (H02-H04), `h01.py` loads LAT-02.
"""
