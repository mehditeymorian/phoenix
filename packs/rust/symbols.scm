(struct_item name: (type_identifier) @name) @struct
(enum_item name: (type_identifier) @name) @enum
(union_item name: (type_identifier) @name) @struct
(type_item name: (type_identifier) @name) @type
(trait_item name: (type_identifier) @name) @trait
(impl_item type: [(type_identifier) @container (generic_type type: (type_identifier) @container)] body: (declaration_list (function_item name: (identifier) @name) @method))
(trait_item body: (declaration_list [(function_signature_item name: (identifier) @name) (function_item name: (identifier) @name)] @method))
(source_file (function_item name: (identifier) @name) @function)
(mod_item body: (declaration_list (function_item name: (identifier) @name) @function))
(mod_item name: (identifier) @name) @module
(macro_definition name: (identifier) @name) @macro
(const_item name: (identifier) @name) @constant
(static_item name: (identifier) @name) @constant
(field_declaration name: (field_identifier) @name) @field
(enum_variant name: (identifier) @name) @field
