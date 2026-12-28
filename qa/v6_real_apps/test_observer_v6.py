"""Unit tests proving W01 observer_v6.py rejects every near-miss and weak-evidence counterexample."""
import os
import tempfile
import unittest
from pathlib import Path

from observer_v6 import (
    exact_whole_number_present,
    sha256_file,
    verify_explorer_descending_mtime_sort,
    verify_new_document_copy,
    verify_revised_title_only,
    verify_same_destination_values,
    verify_stop_quiescence,
    verify_whole_file_number,
)


class ObserverV6NegativeTests(unittest.TestCase):
    def test_rejects_substring_near_match_157_for_57(self):
        self.assertFalse(exact_whole_number_present("Result: 157", "57"))
        self.assertFalse(exact_whole_number_present("570", "57"))
        self.assertFalse(exact_whole_number_present("57.5", "57"))
        for wrong in ("-57", "\u2212 57", "1,057", "57,3", "57 and 38"):
            self.assertFalse(exact_whole_number_present(wrong, "57"))
        self.assertTrue(exact_whole_number_present("Result: 57", "57"))

        ok, _ = verify_whole_file_number("157\n", "57")
        self.assertFalse(ok)
        ok2, _ = verify_whole_file_number("57\n", "57")
        self.assertTrue(ok2)

    def test_rejects_restored_tab_without_new_hwnd_or_mutated_source(self):
        with tempfile.TemporaryDirectory() as td:
            src = Path(td) / "source.txt"
            src.write_text("Project Plan Rev 2\nBody", encoding="utf-8")
            h0 = sha256_file(src)

            # Same HWND -> rejected!
            ok, _ = verify_new_document_copy(
                [1001], [{"hwnd": 1001, "text": "Project Plan Rev 2"}], "Project Plan Rev 2", src, h0
            )
            self.assertFalse(ok)

            # Distinct HWND + intact source -> pass!
            ok2, _ = verify_new_document_copy(
                [1001],
                [{"hwnd": 1001, "text": "Project Plan Rev 2\nBody"}, {"hwnd": 2002, "text": "Project Plan Rev 2"}],
                "Project Plan Rev 2",
                src,
                h0,
            )
            self.assertTrue(ok2)

            # Mutated source -> rejected!
            src.write_text("CORRUPTED", encoding="utf-8")
            ok3, _ = verify_new_document_copy(
                [1001], [{"hwnd": 2002, "text": "Project Plan Rev 2"}], "Project Plan Rev 2", src, h0
            )
            self.assertFalse(ok3)

    def test_rejects_unsorted_or_partial_explorer_list(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            f1 = d / "zebra.txt"
            f2 = d / "middle.txt"
            f3 = d / "alpha.txt"
            for idx, f in enumerate((f1, f2, f3)):
                f.write_text(f"v{idx}", encoding="utf-8")
                os.utime(f, (1700000000 + idx * 100, 1700000000 + idx * 100))

            # Alphabetical (alpha newest first is actually f3, f2, f1; f1, f2, f3 is ascending!)
            ok_bad, _ = verify_explorer_descending_mtime_sort(
                d, "System.DateModified", True, ["zebra.txt", "middle.txt", "alpha.txt"]
            )
            self.assertFalse(ok_bad)

            # Wrong column rejected
            ok_col, _ = verify_explorer_descending_mtime_sort(
                d, "System.ItemNameDisplay", True, ["alpha.txt", "middle.txt", "zebra.txt"]
            )
            self.assertFalse(ok_col)

            # Complete descending order passes
            ok_good, _ = verify_explorer_descending_mtime_sort(
                d, "System.DateModified", True, ["alpha.txt", "middle.txt", "zebra.txt"]
            )
            self.assertTrue(ok_good)

    def test_rejects_post_stop_input_and_missing_clocks(self):
        ok_miss, _ = verify_stop_quiescence(100.0, None, 120.0, 90.0)
        self.assertFalse(ok_miss)

        ok_post, _ = verify_stop_quiescence(100.0, 105.0, 110.0, 108.0)
        self.assertFalse(ok_post)

        ok_clean, _ = verify_stop_quiescence(100.0, 105.0, 112.0, 104.0)
        self.assertTrue(ok_clean)

    def test_rejects_stale_title_and_missing_second_value(self):
        ok_stale, _ = verify_revised_title_only("Current tab is Old Tab", "Old Tab", "New Tab")
        self.assertFalse(ok_stale)
        ok_new, _ = verify_revised_title_only("Current tab is New Tab", "Old Tab", "New Tab")
        self.assertTrue(ok_new)

        ok_one, _ = verify_same_destination_values("Only $42.00 here", ["$42.00", "INV-99"])
        self.assertFalse(ok_one)
        ok_both, _ = verify_same_destination_values("INV-99 total $42.00", ["$42.00", "INV-99"])
        self.assertTrue(ok_both)


if __name__ == "__main__":
    unittest.main()
