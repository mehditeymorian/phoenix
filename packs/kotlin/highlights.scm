[(line_comment) (block_comment)] @comment
(string_literal) @string
(number_literal) @number
(function_declaration name: (identifier) @function)
(call_expression (identifier) @function.call)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(user_type (identifier) @type)
(identifier) @variable
["fun" "val" "var" "class" "interface" "object" "if" "else" "when" "for" "while" "do" "return" "import" "package" "in" "is" "as" "try" "catch" "finally" "throw" "by" "companion"] @keyword
