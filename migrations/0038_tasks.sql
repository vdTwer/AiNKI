-- Tasks: things to do on a schedule, never recalled. Each repeats on the
-- calendar by a recurrence rule (RFC 5545 RRULE, from `starts_on`) or a
-- number of days after it was last done (see recur.rs). A missed day
-- doesn't pile up: `due_on` stays until the task is done or skipped.
CREATE TABLE tasks (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title       TEXT    NOT NULL,
    notes       TEXT    NOT NULL DEFAULT '',
    -- One of the two: the rule, or the days after done.
    rule        TEXT,
    after_days  INTEGER,
    -- Days as YYYY-MM-DD in the person's own days (rollover hour).
    starts_on   TEXT    NOT NULL,
    -- The open day it waits on; NULL once the schedule is over.
    due_on      TEXT,
    paused      INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    CHECK ((rule IS NULL) <> (after_days IS NULL))
);
CREATE INDEX tasks_due ON tasks (user_id, due_on);

-- Every time a task was done, or skipped with the reason why.
CREATE TABLE task_log (
    id       INTEGER PRIMARY KEY,
    task_id  INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    -- The day it was due, and the day it was done or skipped.
    due_on   TEXT    NOT NULL,
    on_day   TEXT    NOT NULL,
    at       INTEGER NOT NULL,
    -- NULL: done. Otherwise skipped, and why ("I can't do this because").
    reason   TEXT    CHECK (reason IS NULL OR length(trim(reason)) > 0)
);
CREATE INDEX task_log_task ON task_log (task_id, id);

CREATE TABLE task_tags (
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    tag     TEXT    NOT NULL,
    PRIMARY KEY (task_id, tag)
) WITHOUT ROWID;
CREATE INDEX task_tags_tag ON task_tags (tag, task_id);
