-- The exact refs/heads/… or refs/remotes/… ref a managed worktree was cut
-- from: the explicit base the user picked, else the branch the primary
-- checkout had checked out. NULL on primary sources, on a worktree cut from a
-- detached HEAD, and on worktrees recorded before this migration; Review then
-- falls back to the default branch, then to worktree_base_commit.
ALTER TABLE project_sources ADD COLUMN worktree_base_ref TEXT;
