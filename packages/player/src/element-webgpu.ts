import { type PropsSchema, ShaderElement as Base } from "./element-base";
import { WebGpuBackend } from "./webgpu/backend";

export type { PropsSchema };

export abstract class ShaderElement extends Base {
	static override readonly backends = {
		webgpu: () => WebGpuBackend.create(),
	};
}
