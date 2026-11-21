"""Renode capture sequence for Flashcards (not yet run).

Run from xous-dev-toolkit:
    python3 scripts/renode_capture.py --app flashcards --script ../precursor-flashcards/capture.py

Contract: run(ctl, outdir) -> number of failed steps. The app is already launched.
"""
import os


def run(ctl, outdir) -> int:
    failures = 0

    def shot(name):
        nonlocal failures
        if not ctl.try_screenshot(os.path.join(outdir, name)):
            failures += 1

    shot("01_deck_list.png")            # demo deck "Xous Basics"
    ctl.inject_line("")                 # Enter: browse the deck
    ctl.sleep(1.0)
    shot("02_question.png")
    ctl.inject_key(" ")                 # flip
    ctl.sleep(1.0)
    shot("03_answer.png")
    ctl.timed_key("BackSpace", after=1.0)   # back to the list
    ctl.inject_key("m")                 # manage deck
    ctl.sleep(1.0)
    shot("04_deck_menu.png")
    ctl.timed_key("BackSpace", after=1.0)
    ctl.inject_key("i")                 # import: shows the one-time code
    ctl.sleep(1.5)
    shot("05_import_waiting.png")
    ctl.timed_key("BackSpace", after=1.5)   # cancel: the listener stops
    shot("06_back_on_list.png")
    return failures
