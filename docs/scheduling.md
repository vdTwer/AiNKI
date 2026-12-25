# Scheduling and studying

AiNKI uses the [FSRS](https://github.com/open-spaced-repetition/fsrs4anki/wiki/The-Algorithm) model through the [`fsrs`](https://crates.io/crates/fsrs) crate (FSRS-6). FSRS tracks each card's *stability* (how long until recall drops to 90%) and *difficulty*. It schedules the next review for when your chance of recalling the card drops to your *desired retention*.

By default there are two answer buttons, **Again** (forgot) and **Good** (remembered). FSRS works well with two buttons. You can turn on **Hard** and **Easy** in settings.

## How each question is scheduled

Each question carries its own settings: its recall aim (desired retention), an exam date, a time limit and whether you type the answer. A new question starts with the aim set under **Settings › Remembering**, 90% unless you change it, and no exam date, time limit or typing. Change them on the question's page under "How it's asked", or for all questions of a namespace (and the namespaces under it) or of a doc at once. A new aim or exam date counts from the question's next review; nothing is rescheduled at once.

The account holds what is the same for every question: the daily count of new questions, the learning and relearning steps, and one set of FSRS parameters.

How the defaults were chosen, following the FSRS project's guidance:

- **Parameters.** The FSRS-6 defaults are fitted on about 10,000 Anki collections. Once you have a few hundred reviews, AiNKI fits FSRS to your own history about once a month by itself (or press **Optimize now** in settings). New parameters are kept only when they predict your past reviews better than the old ones.
- **Recall aim.** 80% to 95% is the useful range. Below about 80% you relearn so much that total work goes up. Above 95%, work climbs steeply: 95% costs about twice the reviews of 90%. Where the least work lies differs from person to person, so Settings simulates the next 30 days at several aims with your own memory and speed. Use a higher aim for a question with an exam close; with an exam date, no review is scheduled after it.
- **Learning steps.** Keep them short (minutes, under a day). Spacing across days is FSRS's job; long learning steps work against the model.
- **New questions a day.** One count for the whole account, 20 unless you change it under **Settings › Studying**. New questions come in the order you wrote them, from all namespaces; studying one namespace alone may use all of what is left. Each new question leads to about 10 reviews in its first month, so 20 a day comes to about 200 reviews a day. Reviews have no limit: what is due is due. A waiting question's page says when it will start, as an estimate that moves as you write questions or change the count; **Start learning now** brings it today, first, without using the count.
- **Fuzz.** Intervals get a small random spread so questions added together don't stay due together.

## Studying

- **Timed questions.** A question can have a time limit, used once you have seen it before. When time runs out the card counts as forgotten; **+10 s** adds time once. Answer times are never used to grade otherwise.
- **Typed answers.** A question can ask you to type the answer first. What you wrote is shown above the answer; you still decide whether you remembered.
- **Sure check.** Optionally say whether you are sure before the answer is shown. It doesn't change the schedule; stats show how often you were right when you felt sure.
- **Quiet hours.** No cards during the hours you choose, on the website (a rest screen, with "Study anyway") or through agents.
- **Breaks.** Optionally suggest a break after a set number of minutes.
- **Catch-up mode.** After time away: no new cards, a daily cap on reviews, and the cards you most likely still remember first. AiNKI offers it when many cards are overdue.
- **Mixed study.** Study all decks at once, or one at a time. Mixing is offered for convenience; there is no good evidence it helps with unrelated material.

## Import from Anki

Upload an `.apkg` or `.colpkg` under **Import**. Each card keeps the first two fields of its note (HTML stripped, Markdown-ish formatting) and the first image on each side. Reversed cards swap the fields, and cloze notes become one card per gap. Review history is imported, so FSRS memory states are computed from your real history and the optimizer can use it. Suspended cards stay suspended.

CSV import takes one card per line (`front,back`). Commas, semicolons or tabs all work.
