# 2026-12-25: nobody connects to the script pipe once it is removed (#155)

Branch `win/155-pipe-stop`, from `main` cd2b3d1. Windows agent.

## Cause
The app was at fault, not only the test. `PipeListener::accept` took the waiting instance out of the
listener and held it while it waited for a client. `Stopper::stop` set the stop event, found nothing
left to close and returned, while that instance was still open on the serving thread. Until that thread
woke, a client could connect. When a client and the stop came in the same moment, the wait told of the
client alone, and the client was served.

## What landed
- `accept` holds the listener's lock for as long as it has an instance a client could open, its wait
  included. `stop` sets the event and then takes the lock, so it returns after the last one is closed.
- `accept` looks at the stop again after a client came, and refuses it.
- Test `nobody_connects_once_stop_is_back`: 500 listeners, each stopped as its thread starts or comes
  back from a client; a connect right after `stop` must fail. No sleep and no retry. Without the fix it
  failed at round 1. The test of the issue is unchanged.

## Mac
No change: `remove` deletes the socket file, and a deleted path refuses a client at once.

## Still open
- Nothing known.

## Numbers
- The pipe tests, run 100 times over with the fix: 0 failures. The test of the issue, also 100 times: 0 failures.
- `ci-local.ps1`: 3,275 passed, 0 failed, 30 ignored.
