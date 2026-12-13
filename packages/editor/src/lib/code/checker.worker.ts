// The checker's worker: the TypeScript language service over the checker's files,
// reached through Comlink. Loaded only when the code pane opens.
import * as Comlink from "comlink";

import { createCheckerWorker } from "./checker";
import { GROUPS_TYPES, LIB_FILES } from "./checker-sources.generated";

Comlink.expose(createCheckerWorker({ libs: LIB_FILES, groups: GROUPS_TYPES }));
