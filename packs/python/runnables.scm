((if_statement condition: (comparison_operator (identifier) @main (string))) (#eq? @main "__name__"))
((function_definition name: (identifier) @test) (#match? @test "^test_"))
