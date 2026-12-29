/**
 * Body tracking for the editor, on its own entry so the editor loads it only for a plan that
 * reads a tracker: the editor imports it dynamically.
 */
export {
	Tracking,
	type TrackingOptions,
	type TrackingPlan,
	type TrackingSet,
	type TrackingStatus,
} from "$player/tracking";
