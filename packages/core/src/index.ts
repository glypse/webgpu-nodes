// The public surface of `$core`. The graph model and every analysis live in
// the Rust core, reached through `wasm/`; this package adds the static data,
// the wire types and the presentation helpers that have no graph rules.
//
// Every name is listed so that consumers' imports are the whole API.

export { groupByHeading, groupResults, highlightParts } from "./catalog/add-menu";
export {
	decodeRgb,
	encodeIn,
	hexToLinear,
	hsvKeepingHue,
	hsvToRgb,
	inGamut,
	lchKeepingHue,
	linearToHex,
	oklchToLinear,
	oklchToLinearUnmapped,
	SRGB_TO_DISPLAY_P3,
	wgslMat3,
} from "./wasm/color";
export type { ColorComponents, ColorMode, Hsv, Lch, Rgb, Rgba } from "./wasm/color";
export type { ColorSpace } from "./generated/ColorSpace";
export type { Command } from "./generated/Command";
export type { CurvePoint } from "./generated/CurvePoint";
export type { CurvePointKind } from "./generated/CurvePointKind";
export type { FrameTint } from "./generated/FrameTint";
export type { Export } from "./generated/Export";
export type { ExportAsset } from "./generated/ExportAsset";
export type { ExportFile } from "./generated/ExportFile";
export type { ExportedPlan } from "./generated/ExportedPlan";
export type { ExportedResource } from "./generated/ExportedResource";
export type { ExportedNode } from "./generated/ExportedNode";
export type { ExportedUniform } from "./generated/ExportedUniform";
export type { ExportedShader } from "./generated/ExportedShader";
export type { ExportedCompute } from "./generated/ExportedCompute";
export type { ExportedBlock } from "./generated/ExportedBlock";
export type { ExportedTexture } from "./generated/ExportedTexture";
export type { ExportedSampler } from "./generated/ExportedSampler";
export type { ExportedBuffer } from "./generated/ExportedBuffer";
export type { ExportedStorage } from "./generated/ExportedStorage";
export type { ExportedGlsl } from "./generated/ExportedGlsl";
export type { ExportedGlslBlock } from "./generated/ExportedGlslBlock";
export type { ExportedGlslSampler } from "./generated/ExportedGlslSampler";
export type { ExportMeta } from "./generated/ExportMeta";
export type { ExportOptions } from "./generated/ExportOptions";
export type { Framework } from "./generated/Framework";
export type { FrameworkInfo } from "./generated/FrameworkInfo";
export { exportFrameworks } from "./wasm/frameworks";
export type { Incompatibility } from "./generated/Incompatibility";
export type { ExportMode } from "./generated/ExportMode";
export type { InlinePlayer } from "./generated/InlinePlayer";
export type { Language } from "./generated/Language";
export type { Renderer } from "./generated/Renderer";
export type { TouchChoice } from "./generated/TouchChoice";
export type { NodePath } from "./generated/NodePath";
export type { Point } from "./generated/Point";
export type { Prop } from "./generated/Prop";
export type { PropBinding } from "./generated/PropBinding";
export type { PropsSchema } from "./generated/PropsSchema";
export type { PathLabelWire } from "./generated/PathLabelWire";
export type { PropType } from "./generated/PropType";
export type { PropVariant } from "./generated/PropVariant";
export type { ProjectSettings } from "./generated/ProjectSettings";
export type { RampStop } from "./generated/RampStop";
export type { Requirement } from "./generated/Requirement";
export type { Target } from "./generated/Target";
export type { Vec2 } from "./generated/Vec2";
export type { VideoEnd } from "./generated/VideoEnd";
export type { VideoPlayback } from "./generated/VideoPlayback";
export type { Viewport } from "./generated/Viewport";
export { interfaceOf, sideOf } from "./graph/editing";
export type { GroupSide } from "./graph/editing";
export { componentKeys, readComponent, withComponent } from "./graph/values";
export { err, ok } from "./result";
export {
	EDITOR_TYPES,
	areaAt,
	closeArea,
	defaultEditor,
	dockArea,
	edgeAt,
	findArea,
	joinAreas,
	moveEdge,
	neighbourSide,
	splitArea,
	swapAreas,
} from "./screen/screen";
export type {
	Area,
	DockTarget,
	EdgeSelection,
	EditorType,
	MinSize,
	Rect,
	Screen,
} from "./screen/screen";
export { enumValue, inputControl } from "./types/controls";
export type { InputControl } from "./types/controls";
export { COLOR_DISPLAYS, TOGGLE_VARIANTS } from "./types/descriptors";
export type {
	ColorDisplay,
	EnumVariant,
	GroupHandleDef,
	HandleType,
	InputOwner,
	NodeColorWidget,
	NodeInputDef,
	NodeSetting,
	SamplerAddress,
	SamplerFilter,
	TypeVariable,
	ZoneItem,
} from "./types/descriptors";
export type { InputValue, NodeData } from "./types/node-data";
export {
	SCALAR_KINDS,
	TYPE_SETS,
	isBuffer,
	isShared,
	isTexture,
	isTracking,
	socketColour,
	socketKind,
	typeComponents,
	typeKind,
	typeSetOf,
	valueType,
	withDefaultType,
} from "./types/values";
export type { BufferMode } from "./generated/BufferMode";
export type { BufferType, ScalarKind, SocketType, WgslType } from "./types/values";
export { assetFile, assetHash, assetKindOf, assetName } from "./wasm/assets";
export {
	analyseAudio,
	type AudioClip,
	type AudioSet,
	type BlockTrack,
	describeAudio,
	liveLayout,
	liveProgram,
	type LiveLayout,
	newAudioSet,
	pcmClip,
	trackFromBytes,
	wavClip,
} from "./wasm/audio";
export {
	describeRecording,
	encodeRecording,
	openRecording,
	type RecordingPlayback,
} from "./wasm/recording";
export { packBundle, parseGroups, unpackBundle, verifiedFiles } from "./wasm/bundle";
export { packZip } from "./wasm/zip";
export type { Bundle, BundleKind, GroupsFile } from "./wasm/bundle";
export type { GroupEntry } from "./generated/GroupEntry";
export {
	CURVE_PRESETS,
	LINEAR_CURVE,
	addCurvePoint,
	curveSegments,
	flipCurveX,
	flipCurveY,
	insertCurvePoint,
	moveCurveHandle,
	moveCurvePoint,
	pointHandles,
	removeCurvePoint,
	segmentPoint,
	setCurvePointKind,
} from "./wasm/curve";
export { analyzeFrames, estimateFrameHeader, frameRects, unionOf } from "./wasm/frames";
export type { Box, FrameAnalysis, FrameSize, ZoneBubble } from "./wasm/frames";
export { GraphModel, libraryGroupDocument, ROOT_ID, sameItems } from "./wasm/model";
export type {
	Diagnostic,
	GraphModelState,
	GroupTextDiagnostic,
	LayoutCommand,
	ShaderOptions,
} from "./wasm/model";
export { forgetLoadedModules, preloadEditorModules } from "./wasm/modules";
export { buildGroupText, groupTextHighlights } from "./wasm/group-text";
export type { GroupTextBuild, GroupTextHighlight } from "./wasm/group-text";
export {
	DEFAULT_PLAYBACK,
	DISPLAY_P3_FIELD,
	PLAN_TARGET,
	SIMULATION_DELTA_FIELD,
	VIDEO_INTERVAL,
} from "./wasm/plan";
export type {
	FrameArg,
	FrameDependencies,
	FrameEnv,
	FrameRef,
	GlslFailure,
	GlslProgram,
	CopyDecl,
	LoopDecl,
	LoopItem,
	PassDecl,
	PlanNode,
	ResourceDecl,
	ComputeProgram,
	ShaderProgram,
	StateRead,
	TextureFormat,
	TextureSize,
	TextureSource,
	UniformBlock,
	UniformScalar,
	UniformValue,
} from "./wasm/plan";
export {
	addRampStop,
	colorRampStops,
	distributeRamp,
	evaluateRamp,
	flipRamp,
	moveRampStop,
	newStopPosition,
	removeRampStop,
} from "./wasm/ramp";
export type { RampModes, Vec4 } from "./wasm/ramp";
export {
	boundType,
	canCompile,
	customSockets,
	groupInputDef,
	hidesLinks,
	indexSwitchCases,
	isInferredItem,
	isZoneNodeType,
	hasTextureItems,
	keepsTextures,
	mipsProblem,
	nextVariantValue,
	offeredFor,
	ownerExists,
	renderItemFormat,
	renderItemType,
	settingValue,
	variantTypes,
	zoneItems,
	zoneKindOf,
	zoneMaxIterations,
} from "./wasm/rules";
export type { CustomSockets, SocketSide } from "./wasm/rules";
export {
	evaluateFrame,
	frameDependencies,
	frameProgramOf,
	freeFrameProgram,
	mipLevelCount,
	mipWeights,
	planPasses,
	videoTime,
} from "./wasm/runtime";
export type { FrameValues } from "./wasm/runtime";
export type { FrameProgram, PlayerHandle, RenderPlan } from "./wasm/render-plan";
export { createPlayerClock } from "./wasm/player";
export { coreBindings, coreMemory } from "./wasm/init";
export { coreWasmModule } from "./wasm/module";
export type { PlayerClockHandle } from "./wasm/player";
export {
	BUNDLE_EXTENSIONS,
	COLOR_SPACES,
	DEFAULT_MAX_ITERATIONS,
	DYNAMIC_NODE_TYPES,
	FLOAT_TYPES,
	FRAME_TINTS,
	LAYOUT_FRAME,
	MAX_BUNDLE_BYTES,
	MAX_CANVAS_SIZE,
	MAX_FPS,
	MAX_PASS_ITERATIONS,
	DOMAIN_OF_SIZE,
	DOMAIN_SETTING,
	NEW_ITEM_HANDLE,
	TEXELS_SETTING,
	WORKGROUP_SETTING,
	RAMP_HUE,
	RAMP_HUES,
	RAMP_INTERPOLATION,
	RAMP_INTERPOLATIONS,
	RAMP_SPACE,
	RAMP_SPACES,
	SOCKET_TYPES,
	TEXTURE_FORMATS,
	VIDEO_ENDS,
	WGSL_TYPES,
	defaultScene,
	defaultScreen,
	defaultSettings,
	nodeRegistry,
	standardLibrary,
} from "./wasm/static";
export type {
	AddMenuEntry,
	Asset,
	AssetKind,
	GraphDocument,
	GraphDocumentNode,
	GraphEdge,
	GraphNode,
	GraphProject,
	HistoryCounts,
	HydratedGraphDocument,
	HydratedGraphProject,
	LoadError,
	LoadResult,
	MenuSection,
	NodeClipboard,
	NodeType,
	PendingConnection,
	SearchResult,
	StandardLibraryEntry,
	Zone,
	ZoneAnalysis,
} from "./wasm/wire";
