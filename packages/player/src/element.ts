import { type PropsSchema, ShaderElement as Base } from "./element-base";
import { WebGl2Backend } from "./webgl2/backend";
import { WebGpuBackend } from "./webgpu/backend";

export type { PropsSchema };

export abstract class ShaderElement extends Base {
	static override readonly backends = {
		webgpu: () => WebGpuBackend.create(),
		webgl2: () =>
			new Promise<WebGl2Backend>((resolve) => {
				resolve(WebGl2Backend.create());
			}),
	};
}
