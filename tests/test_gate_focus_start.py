"""Return in the search box of Windows' Start menu opens the best match. The
Windows client names that box AXSearchField (uia.rs, is_start_search); any
other field that is only called a search box still asks."""

from freeflow.safety.gate import return_may_send


def test_start_search_does_not_ask_and_a_lookalike_does():
    assert not return_may_send({"role": "AXSearchField", "title": "Casella di ricerca"}, None)
    assert return_may_send({"role": "field", "title": "Casella di ricerca"}, None)
    assert return_may_send({"role": "field", "title": "Search box"}, None)
