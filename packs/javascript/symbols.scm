(class_declaration name: (_) @name) @class
(method_definition name: (_) @name) @method
(program [(function_declaration name: (identifier) @name) (generator_function_declaration name: (identifier) @name)] @function)
(export_statement [(function_declaration name: (identifier) @name) (generator_function_declaration name: (identifier) @name)] @function)
(program (lexical_declaration (variable_declarator name: (identifier) @name value: [(arrow_function) (function_expression)]) @function))
(export_statement (lexical_declaration (variable_declarator name: (identifier) @name value: [(arrow_function) (function_expression)]) @function))
(program (lexical_declaration (variable_declarator name: (identifier) @name value: [(object) (array) (call_expression) (new_expression) (string) (number) (template_string) (identifier) (member_expression) (binary_expression)]) @constant))
(export_statement (lexical_declaration (variable_declarator name: (identifier) @name value: [(object) (array) (call_expression) (new_expression) (string) (number) (template_string) (identifier) (member_expression) (binary_expression)]) @constant))
