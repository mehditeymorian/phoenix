((source_file (package_clause (package_identifier) @_package) (function_declaration name: (identifier) @main)) (#eq? @_package "main") (#eq? @main "main"))
((function_declaration name: (identifier) @test) (#match? @test "^(Test|Example|Fuzz)([A-Z_].*)?$"))
((function_declaration name: (identifier) @bench) (#match? @bench "^Benchmark"))
