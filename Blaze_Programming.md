# Blaze Programming

## Part I: Intro
### 1. Blaze
Blaze = programming language. 
Syntax = C/Python hybrid.

### 2. Hello World
```blaze
print("Hello World")
```

## Part II: Core
### 3. Variables & Operators
```blaze
x = 10
y = 5
print(x + y)
print(x % y)
```

### 4. Conditionals
```blaze
if x > y {
    print("x > y")
} else if x == y {
    print("x == y")
} else {
    print("x < y")
}
```

### 5. Loops
```blaze
for i in range(1, 10) {
    print(i)
}
```

### 6. Functions
```blaze
def add(a, b) {
    return a + b
}
print(add(2, 3))
```

### 7. Full Example
```blaze
def fizzbuzz(n) {
    if n % 15 == 0 {
        return "FizzBuzz"
    } else if n % 3 == 0 {
        return "Fizz"
    } else if n % 5 == 0 {
        return "Buzz"
    } else {
        return n
    }
}

print("--- FizzBuzz ---")
for i in range(1, 21) {
    print(i, ":", fizzbuzz(i))
}
```
