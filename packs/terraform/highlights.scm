(comment) @comment
(block (identifier) @keyword)
(attribute (identifier) @property)
(function_call (identifier) @function)
(variable_expr (identifier) @variable)
(get_attr (identifier) @property)
(string_lit) @string
(quoted_template) @string
(heredoc_template) @string
(numeric_lit) @number
[(bool_lit) (null_lit)] @constant.builtin
["for" "in" "if"] @keyword
