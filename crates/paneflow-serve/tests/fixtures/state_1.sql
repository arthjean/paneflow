PRAGMA application_id = 1346784343;
PRAGMA user_version = 1;
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE workspaces (
    id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
CREATE TABLE tabs (
    id INTEGER PRIMARY KEY,
    workspace INTEGER NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
CREATE TABLE detached (
    id INTEGER PRIMARY KEY,
    workspace INTEGER NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;
INSERT INTO meta VALUES ('layout', '{"version":4,"active_workspace":20,"active_space":null,"next_id":61,"revision":42}');
INSERT INTO meta VALUES ('notices', '[]');
INSERT INTO meta VALUES ('session_file', '');
INSERT INTO meta VALUES ('written_by', '0.20.0');
INSERT INTO workspaces VALUES (5, 0, '{"id":5,"title":"home","cwd":"/home/me","space":null,"tabs":[],"active_tab":0,"extras":{"durable_id":"c963cfe0-afae-4a3b-b909-6a04e7d80068","legacy_layout":null,"custom_buttons":[],"expanded_paths":[],"managed_worktrees":[],"sidebar_collapsed":false,"muted":false}}');
INSERT INTO workspaces VALUES (20, 1, '{"id":20,"title":"work","cwd":"/work","space":null,"tabs":[],"active_tab":0,"extras":{"durable_id":"26b563b1-e794-4e14-a145-4c40c439f34a","legacy_layout":null,"custom_buttons":[],"expanded_paths":["src"],"managed_worktrees":[],"sidebar_collapsed":true,"muted":true}}');
INSERT INTO tabs VALUES (6, 5, 0, '{"id":6,"name":null,"root":{"kind":"pane","id":8,"slot":7,"surface":{"id":9,"definition":{"surface_type":"terminal","name":null,"custom_name":"idle","command":null,"cwd":"/work","env":null,"focus":null}}},"focused":7,"zoomed":null,"worktree":null,"extras":{"worktree_raw":null,"muted":false,"pull_request":null,"dock":null}}');
INSERT INTO tabs VALUES (21, 20, 0, '{"id":21,"name":"build","root":{"kind":"split","id":60,"direction":"vertical","children":[{"node":{"kind":"pane","id":40,"slot":30,"surface":{"id":50,"definition":{"surface_type":"terminal","name":null,"custom_name":"a","command":null,"cwd":"/work","env":null,"focus":null,"agent":"claude","session":"d96e5adf-a2be-4e31-ac8b-e7d742840d2b"}}},"ratio":0.25},{"node":{"kind":"pane","id":41,"slot":31,"surface":{"id":51,"definition":{"surface_type":"terminal","name":null,"custom_name":"b","command":null,"cwd":"/work","env":null,"focus":null}}},"ratio":0.75}]},"focused":32,"zoomed":31,"floating":[{"id":22,"root":{"kind":"pane","id":42,"slot":32,"surface":{"id":52,"definition":{"surface_type":"a_type_from_later","name":null,"custom_name":"later","command":null,"cwd":null,"env":null,"focus":null}}},"bounds":{"x":0.1,"y":0.1,"width":0.5,"height":0.5},"minimized":false}],"floating_zoomed":32,"focus_order":[31,32],"worktree":null,"extras":{"worktree_raw":null,"muted":false,"pull_request":null,"dock":null}}');
INSERT INTO detached VALUES (55, 20, 0, '{"id":55,"definition":{"surface_type":"terminal","custom_name":"aside","cwd":"/work"}}');
