/**
 * Body tracking for the editor, on its own entry so the editor loads it only for a plan that
 * reads a tracker: the editor imports it dynamically.
 */
export {
	isTrackingSet,
	type PointTracks,
	Tracking,
	type TrackingOptions,
	type TrackingPlan,
	type TrackingSet,
	type TrackingStatus,
	TRACKING_SETS,
} from "$player/tracking";
export { Analysis } from "$player/tracking/analysis";
export {
	isTrackingModel,
	TRACKING_MODEL_FILES,
	trackingFiles,
	trackingReadme,
	verifyTrackingFile,
} from "$player/tracking/files";
