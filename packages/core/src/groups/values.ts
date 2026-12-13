/** A socket of the group being described: what an earlier call returned. */
export class Socket {
	readonly handle: number;

	constructor(handle: number) {
		this.handle = handle;
	}
}

/** A type variable of the group being described: a type its sockets share, decided per node. */
export class TypeVar {
	readonly index: number;

	constructor(index: number) {
		this.index = index;
	}
}

/** What a call takes as a value: a socket from an earlier call, or a literal (a number, a boolean, or a vector's components). */
export type GroupOperand = Socket | number | boolean | readonly number[];

/** A value as the builder's JSON reads it. */
export function operandWire(operand: GroupOperand): unknown {
	return operand instanceof Socket ? { socket: operand.handle } : operand;
}
