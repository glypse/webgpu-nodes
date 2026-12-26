/**
 * Tree-sitter grammar for group text (.wgn). The hand-written parser in
 * packages/core/crates/group-text is the reference: every file that parses there
 * parses here without ERROR nodes. Newlines are whitespace, so statements are
 * separated by the grammar's shape rather than by line ends; the grammar therefore
 * accepts some texts the Rust parser refuses, and the Rust parser decides validity.
 *
 * `build.ts` compiles this file to `grammar.js` and runs `tree-sitter generate`.
 * The tree-sitter DSL (`grammar`, `seq`, `choice`, …) is a set of globals in that
 * run, declared below so this file type-checks on its own.
 */

/** A rule value of the DSL: a string or pattern, or an opaque rule object. */
type Rule = string | RegExp | RuleObject;
type RuleObject = {
	readonly tree_sitter: "rule";
};
type Rules = Record<string, Rule>;

declare function grammar(config: {
	name: string;
	extras?: ($: Rules) => Rule[];
	word?: ($: Rules) => Rule;
	conflicts?: ($: Rules) => Rule[][];
	rules: Record<string, ($: Rules) => Rule>;
}): unknown;
declare function seq(...rules: Rule[]): Rule;
declare function choice(...rules: Rule[]): Rule;
declare function repeat(rule: Rule): Rule;
declare function repeat1(rule: Rule): Rule;
declare function optional(rule: Rule): Rule;
declare const token: {
	(rule: Rule): Rule;
	immediate(rule: Rule): Rule;
};
declare function field(name: string, rule: Rule): Rule;
declare function alias(rule: Rule, name: Rule): Rule;
declare const prec: {
	(level: number | string, rule: Rule): Rule;
	left(rule: Rule): Rule;
	left(level: number | string, rule: Rule): Rule;
	dynamic(level: number, rule: Rule): Rule;
};

const PREC = {
	assign: 1,
	or: 2,
	and: 3,
	bitor: 4,
	bitxor: 5,
	bitand: 6,
	equality: 7,
	compare: 8,
	shift: 9,
	additive: 10,
	multiplicative: 11,
	unary: 12,
	postfix: 13,
} as const;

const BINARY: readonly [string, number][] = [
	["||", PREC.or],
	["&&", PREC.and],
	["|", PREC.bitor],
	["^", PREC.bitxor],
	["&", PREC.bitand],
	["==", PREC.equality],
	["!=", PREC.equality],
	["<", PREC.compare],
	["<=", PREC.compare],
	[">", PREC.compare],
	[">=", PREC.compare],
	["<<", PREC.shift],
	[">>", PREC.shift],
	["+", PREC.additive],
	["-", PREC.additive],
	["*", PREC.multiplicative],
	["/", PREC.multiplicative],
	["%", PREC.multiplicative],
];

const ZONE_KEYWORDS: readonly string[] = ["repeat", "passes"];

function commaSep(rule: Rule): Rule {
	return optional(commaSep1(rule));
}

function commaSep1(rule: Rule): Rule {
	return seq(rule, repeat(seq(",", rule)), optional(","));
}

function sep1(separator: string, rule: Rule): Rule {
	return seq(rule, repeat(seq(separator, rule)));
}

module.exports = grammar({
	name: "group_text",

	extras: ($) => [/\s/, $.comment],

	word: ($) => $.identifier,

	rules: {
		source_file: ($) => repeat($._item),

		_item: ($) => choice($.group, $._statement),

		group: ($) =>
			seq(
				repeat($.attribute),
				"group",
				field("id", $.group_id),
				optional(field("label", $.string)),
				$.block,
			),

		group_id: () => token(/[a-z][a-z0-9]*(-[a-z0-9]+)*/),

		block: ($) => seq("{", repeat($._statement), "}"),

		_statement: ($) =>
			seq(
				repeat($.attribute),
				choice(
					$.input,
					$.output,
					$.type_declaration,
					$.let,
					$.frame,
					$.state,
					$.zone,
					$.compute_zone,
					$.simulate,
					$.delete,
					$.rename,
					$.assignment,
					$.expression_statement,
				),
			),

		attribute: ($) =>
			seq(
				"@",
				field("name", $.identifier),
				optional(seq("(", commaSep(choice($.attribute_argument, $._expression)), ")")),
			),

		attribute_argument: ($) =>
			choice(
				seq(field("name", $.identifier), "=", $._expression),
				seq(field("name", $.identifier), ":", $._type),
			),

		input: ($) =>
			seq(
				"in",
				field("name", $.identifier),
				":",
				$._type,
				optional($.string),
				optional(seq("=", $._expression)),
				optional($.string),
			),

		output: ($) =>
			seq(
				"out",
				field("name", $.identifier),
				optional(seq(":", $._type)),
				optional($.string),
				optional(seq("=", $._expression)),
			),

		type_declaration: ($) => seq("type", field("name", $.identifier), "=", $._type),

		let: ($) => seq("let", field("name", $.identifier), "=", $._expression),

		frame: ($) => seq("frame", optional($.string), optional($.string), $.block),

		state: ($) =>
			seq(
				"state",
				field("name", $.identifier),
				optional(seq(":", $._type)),
				optional(seq("=", $._expression)),
			),

		zone: ($) =>
			seq(
				field("kind", alias(choice(...ZONE_KEYWORDS), $.zone_keyword)),
				field("count", $._expression),
				optional(seq("as", field("clock", $.identifier))),
				$.block,
			),

		compute_zone: ($) =>
			seq(
				"compute",
				repeat($.attribute),
				optional(seq("as", field("clock", $.identifier))),
				$.block,
			),

		simulate: ($) =>
			seq("simulate", optional(seq("as", field("clock", $.identifier))), $.block),

		delete: ($) => seq("delete", $.identifier),

		rename: ($) => seq("rename", $.identifier, "to", $.identifier),

		assignment: ($) =>
			prec.dynamic(
				2,
				seq(
					field("target", $.identifier),
					optional(seq(".", field("socket", $.identifier))),
					// A write of a buffer's element, or of a texture's texel.
					optional(seq("[", field("index", $._expression), "]")),
					field(
						"operator",
						choice("=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="),
					),
					$._expression,
				),
			),

		// A statement that is only an expression is a sink such as `frag_output(…)`.
		expression_statement: ($) => $.call,

		_expression: ($) => choice($.binary_expression, $.unary_expression, $._primary),

		binary_expression: ($) =>
			choice(
				...BINARY.map(([operator, precedence]) =>
					prec.left(precedence, seq($._expression, operator, $._expression)),
				),
			),

		unary_expression: ($) => prec(PREC.unary, seq(choice("-", "!", "~"), $._expression)),

		_primary: ($) =>
			choice(
				$.identifier,
				$.number,
				$.boolean,
				$.string,
				$.call,
				$.member,
				$.index_switch,
				$.list,
				$.match,
				$.render,
				$.wgsl,
				$.parenthesized,
			),

		parenthesized: ($) => seq("(", $._expression, ")"),

		call: ($) =>
			prec(
				PREC.postfix,
				seq(
					field("callee", $.identifier),
					// Type arguments sit straight against the callee, as `declare<vec3f>(…)`: a
					// `<` after a space is a comparison.
					optional(seq(token.immediate(prec(1, "<")), commaSep1($._type), ">")),
					"(",
					commaSep(choice($.argument, $._expression)),
					")",
				),
			),

		argument: ($) => seq(field("name", $.identifier), "=", $._expression),

		member: ($) => prec.left(PREC.postfix, seq($._primary, ".", field("member", $.identifier))),

		// A curve's `points` or a color ramp's `stops`: a list with no index.
		list: ($) => seq("[", commaSep($._expression), "]"),

		index_switch: ($) =>
			prec(PREC.postfix, seq("[", commaSep($._expression), "]", "[", $._expression, "]")),

		match: ($) =>
			seq(
				"match",
				$._expression,
				optional(seq("as", $._type)),
				"{",
				repeat(seq($.match_arm, optional(","))),
				"}",
			),

		match_arm: ($) => seq(sep1("|", choice("_", $._expression)), "=>", $._expression),

		render: ($) => seq("render", repeat($.attribute), $.block),

		wgsl: ($) =>
			seq(
				optional(seq("compute", repeat($.attribute))),
				"wgsl",
				"(",
				commaSep(choice($.argument, $._expression)),
				")",
				optional(
					seq(
						"->",
						"(",
						commaSep(seq(repeat($.attribute), $.identifier, ":", $._type)),
						")",
					),
				),
				optional(seq("module", $.raw_string)),
				$.raw_string,
			),

		_type: ($) => choice($.union_type, $._single_type),

		union_type: ($) => prec.left(seq($._single_type, repeat1(seq("|", $._single_type)))),

		_single_type: ($) =>
			choice($.type_name, $.generic_type, $.array_type, $.enum_type, $.type_variable_list),

		type_name: ($) => $.identifier,

		type_variable_list: ($) => seq("(", $._type, ")"),

		generic_type: ($) => seq($.identifier, "<", commaSep1($._type), ">"),

		array_type: ($) => seq("array", "<", $._type, ",", $.number, ">"),

		enum_type: ($) =>
			seq(
				"enum",
				optional(seq("(", $.identifier, ")")),
				"{",
				commaSep($.variant),
				optional(","),
				"}",
			),

		variant: ($) =>
			seq(
				repeat($.attribute),
				$.identifier,
				optional(seq("(", $._type, ")")),
				optional(seq("=", $._expression)),
				optional($.string),
			),

		identifier: () => /[A-Za-z_][A-Za-z0-9_]*/,

		number: () =>
			token(
				choice(
					/0[xX][0-9a-fA-F]+[iu]?/,
					/(\d+\.\d*|\.\d+|\d+)([eE][+-]?\d+)?[fiuh]?/,
					/\d+[fiuh]?/,
				),
			),

		boolean: () => choice("true", "false"),

		string: () => token(seq('"', repeat(choice(/[^"\\\n]/, /\\./)), '"')),

		raw_string: () => token(seq('"""', /([^"]|"[^"]|""[^"])*/, '"""')),

		comment: () => token(seq("//", /[^\n]*/)),
	},
});
