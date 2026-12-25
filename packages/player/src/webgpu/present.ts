import type { ColorSpace } from "$core";

import { SRGB_TO_DISPLAY_P3 } from "../generated/colour";
import type { GpuTexture } from "./texture";

/** `m` as a WGSL `mat3x3f`, whose constructor takes columns. */
function wgslMat3(m: typeof SRGB_TO_DISPLAY_P3): string {
	const column = (i: number) => `vec3f(${m.map((row) => row[i]?.toFixed(9)).join(", ")})`;
	return `mat3x3f(${column(0)}, ${column(1)}, ${column(2)})`;
}

/**
 * The encoding a colour goes through to reach a canvas: converted to Display P3
 * primaries when asked, the sRGB transfer curve applied, and premultiplied for
 * a canvas (exports keep it straight). Presents and direct draws both append
 * it, so its names are `present_`-prefixed, which a program's code never uses.
 */
export const ENCODING_WGSL = `
override present_display_p3: bool = false;
override present_premultiply: bool = true;

const PRESENT_SRGB_TO_P3 = ${wgslMat3(SRGB_TO_DISPLAY_P3)};

fn present_encode(c: vec3f) -> vec3f {
	let v = max(c, vec3f(0.0));
	return select(1.055 * pow(v, vec3f(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3f(0.0031308));
}

fn present_color(color: vec4f) -> vec4f {
	var rgb = color.rgb;
	if (present_display_p3) {
		rgb = PRESENT_SRGB_TO_P3 * rgb;
	}
	rgb = present_encode(rgb);
	let alpha = clamp(color.a, 0.0, 1.0);
	if (present_premultiply) {
		return vec4f(rgb * alpha, alpha);
	}
	return vec4f(rgb, alpha);
}
`;

/** The linear-sRGB colour a present reads, encoded for the canvas. */
const PRESENT_WGSL = `
@group(0) @binding(0) var source: texture_2d<f32>;
${ENCODING_WGSL}
@vertex
fn present_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
	let corner = vec2f(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
	return vec4f(corner, 0.0, 1.0);
}

@fragment
fn present_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
	return present_color(textureLoad(source, vec2u(position.xy), 0));
}
`;

export type PresentSpec = {
	format: GPUTextureFormat;
	colorSpace: ColorSpace;
	premultiply: boolean;
};

/** Pipelines presenting a linear texture, one per output format and encoding. */
export class Presenter {
	private module: GPUShaderModule;
	private layout: GPUBindGroupLayout;
	private pipelineLayout: GPUPipelineLayout;
	private pipelines = new Map<string, GPURenderPipeline>();
	private bindGroups = new WeakMap<GPUTexture, GPUBindGroup>();

	constructor(private device: GPUDevice) {
		this.module = device.createShaderModule({ code: PRESENT_WGSL });
		this.layout = device.createBindGroupLayout({
			entries: [
				{
					binding: 0,
					visibility: GPUShaderStage.FRAGMENT,
					texture: { sampleType: "unfilterable-float" },
				},
			],
		});
		this.pipelineLayout = device.createPipelineLayout({ bindGroupLayouts: [this.layout] });
	}

	private pipeline({ format, colorSpace, premultiply }: PresentSpec): GPURenderPipeline {
		const key = `${format}|${colorSpace}|${String(premultiply)}`;
		let pipeline = this.pipelines.get(key);
		if (!pipeline) {
			pipeline = this.device.createRenderPipeline({
				layout: this.pipelineLayout,
				vertex: { module: this.module },
				fragment: {
					module: this.module,
					targets: [{ format }],
					constants: {
						present_display_p3: colorSpace === "display-p3" ? 1 : 0,
						present_premultiply: premultiply ? 1 : 0,
					},
				},
			});
			this.pipelines.set(key, pipeline);
		}
		return pipeline;
	}

	/** Encode a pass drawing `source` into `target`, both the same size. */
	encode(
		encoder: GPUCommandEncoder,
		source: GpuTexture,
		target: GPUTextureView,
		options: PresentSpec,
	) {
		let bindGroup = this.bindGroups.get(source.native);
		if (!bindGroup) {
			bindGroup = this.device.createBindGroup({
				layout: this.layout,
				entries: [{ binding: 0, resource: source.sampled() }],
			});
			this.bindGroups.set(source.native, bindGroup);
		}
		const pass = encoder.beginRenderPass({
			colorAttachments: [{ view: target, loadOp: "clear", storeOp: "store" }],
		});
		pass.setPipeline(this.pipeline(options));
		pass.setBindGroup(0, bindGroup);
		pass.draw(3);
		pass.end();
	}
}
