-- Both triggers live on other tables, so dropping the table would leave them
-- behind, failing every later sign-out. They go first.
DROP TRIGGER phone_running_leaves_with_account;
DROP TRIGGER phone_running_leaves_with_pairing;
DROP TABLE phone_running;
