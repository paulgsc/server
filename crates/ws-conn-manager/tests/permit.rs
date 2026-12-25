//! What a permit gives back.

use ws_conn_manager::ConnectionGuard;

/// A permit dropped without `release`, as when an upgrade fails, gives its
/// slot back as a released one does.
#[tokio::test]
async fn a_dropped_permit_gives_its_slot_back_as_a_released_one_does() {
	let guard = ConnectionGuard::new();
	for release in [true, false] {
		let Ok(permit) = guard.acquire("a".to_owned()).await else { panic!("not admitted") };
		assert_eq!((guard.active_per_client("a"), guard.active_global()), (1, 1));
		if release {
			permit.release();
		} else {
			drop(permit);
		}
		assert_eq!((guard.active_per_client("a"), guard.active_global()), (0, 0));
	}
}
