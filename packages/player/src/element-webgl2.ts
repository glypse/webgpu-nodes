import { type PropsSchema, ShaderElement as Base } from "./element-base";
import { WebGl2Backend } from "./webgl2/backend";

export type { PropsSchema };

export abstract class ShaderElement extends Base {
	static override readonly backends = {
		webgl2: () =>
			new Promise<WebGl2Backend>((resolve) => {
				resolve(WebGl2Backend.create());
			}),
	};
}
