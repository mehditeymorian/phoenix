(class_declaration name: (_) @name) @class
(method_definition name: (_) @name) @method
(program [(function_declaration name: (identifier) @name) (generator_function_declaration name: (identifier) @name)] @function)
(export_statement [(function_declaration name: (identifier) @name) (generator_function_declaration name: (identifier) @name)] @function)
(program (lexical_declaration (variable_declarator name: (identifier) @name value: [(arrow_function) (function_expression)]) @function))
(export_statement (lexical_declaration (variable_declarator name: (identifier) @name value: [(arrow_function) (function_expression)]) @function))
(program (lexical_declaration (variable_declarator name: (identifier) @name value: [(object) (array) (call_expression) (new_expression) (string) (number) (template_string) (identifier) (member_expression) (binary_expression)]) @constant))
(export_statement (lexical_declaration (variable_declarator name: (identifier) @name value: [(object) (array) (call_expression) (new_expression) (string) (number) (template_string) (identifier) (member_expression) (binary_expression)]) @constant))
(abstract_class_declaration name: (_) @name) @class
(interface_declaration name: (type_identifier) @name) @interface
(type_alias_declaration name: (type_identifier) @name) @type
(enum_declaration name: (identifier) @name) @enum
(property_signature name: (property_identifier) @name) @field
(method_signature name: (property_identifier) @name) @method
(public_field_definition name: (property_identifier) @name) @field
