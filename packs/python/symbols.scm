(class_definition name: (identifier) @name) @class
(module (function_definition name: (identifier) @name) @function)
(module (decorated_definition (function_definition name: (identifier) @name) @function))
(class_definition body: (block (function_definition name: (identifier) @name) @method))
(class_definition body: (block (decorated_definition (function_definition name: (identifier) @name) @method)))
(module (expression_statement (assignment left: (identifier) @name) @variable))
