(comment) @comment

(string) @string
(raw_string) @string
(number) @number
(boolean) @boolean

[
  "group"
  "in"
  "out"
  "let"
  "state"
  "frame"
  "type"
  "delete"
  "rename"
  "to"
  "as"
  "match"
  "wgsl"
  "render"
  "compute"
  "simulate"
  "enum"
  "array"
  (zone_keyword)
] @keyword

[
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "&="
  "|="
  "^="
  "<<="
  ">>="
  "+"
  "-"
  "*"
  "/"
  "%"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "&&"
  "||"
  "!"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  "=>"
  "->"
] @operator

(attribute name: (identifier) @attribute)
(group_id) @type
(type_name) @type
(generic_type (identifier) @type)
(union_type) @type
(call callee: (identifier) @function)
(member member: (identifier) @property)
(argument name: (identifier) @variable.parameter)
(attribute_argument name: (identifier) @variable.parameter)
(variant (identifier) @constant)
(identifier) @variable
