(class_declaration name: (identifier) @name) @class
(mixin_declaration (identifier) @name) @class
(extension_declaration name: (identifier) @name) @class
(enum_declaration name: (identifier) @name) @enum
(function_signature name: (identifier) @name) @function
(method_signature (function_signature name: (identifier) @name)) @method
(method_signature (getter_signature name: (identifier) @name)) @method
(method_signature (setter_signature name: (identifier) @name)) @method
