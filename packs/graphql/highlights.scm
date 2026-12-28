(comment) @comment
(string_value) @string
(int_value) @number
(float_value) @number
(boolean_value) @constant
(null_value) @constant
(description) @comment.documentation
(variable) @variable.parameter
(directive (name) @attribute)
(named_type (name) @type)
(object_type_definition (name) @type)
(interface_type_definition (name) @type)
(enum_type_definition (name) @type)
(input_object_type_definition (name) @type)
(scalar_type_definition (name) @type)
(union_type_definition (name) @type)
(enum_value (name) @constant)
(field_definition (name) @property)
(input_value_definition (name) @variable.parameter)
(field (name) @property)
(argument (name) @variable.parameter)
(operation_definition (name) @function)
(fragment_name (name) @function)
["query" "mutation" "subscription" "fragment" "on" "type" "interface" "enum" "input" "scalar" "union" "extend" "implements" "schema" "directive"] @keyword
["{" "}" "(" ")" "[" "]" ":" "!" "=" "|" "&"] @punctuation
