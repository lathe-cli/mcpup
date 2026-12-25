function deepEqual(a, b) {
  if (a === b) return true;
  if (typeof a !== typeof b) return false;
  if (a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((item, index) => deepEqual(item, b[index]));
  }
  if (typeof a === "object") {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    return keysA.every((key) => Object.hasOwn(b, key) && deepEqual(a[key], b[key]));
  }
  return false;
}

function typeOf(value) {
  if (value === null) return "null";
  if (Array.isArray(value)) return "array";
  if (Number.isInteger(value)) return "integer";
  return typeof value;
}

function matchesType(value, expected) {
  const actual = typeOf(value);
  if (expected === "number") return actual === "number" || actual === "integer";
  return actual === expected;
}

function resolveRef(root, ref) {
  if (!ref.startsWith("#/")) throw new Error(`unsupported $ref: ${ref}`);
  return ref
    .slice(2)
    .split("/")
    .map((part) => part.replace(/~1/g, "/").replace(/~0/g, "~"))
    .reduce((node, part) => {
      if (node === undefined || node === null) throw new Error(`unresolved $ref: ${ref}`);
      return node[part];
    }, root);
}

export function validate(schema, value, root = schema, path = "$") {
  const errors = [];
  if (schema === true) return errors;
  if (schema === false) {
    errors.push(`${path}: schema is false`);
    return errors;
  }
  if (schema.$ref) {
    return validate(resolveRef(root, schema.$ref), value, root, path);
  }
  if (schema.type !== undefined) {
    const allowed = Array.isArray(schema.type) ? schema.type : [schema.type];
    if (!allowed.some((type) => matchesType(value, type))) {
      errors.push(`${path}: expected type ${allowed.join("|")}, got ${typeOf(value)}`);
      return errors;
    }
  }
  if (schema.const !== undefined && !deepEqual(schema.const, value)) {
    errors.push(`${path}: expected const ${JSON.stringify(schema.const)}, got ${JSON.stringify(value)}`);
  }
  if (schema.enum !== undefined && !schema.enum.some((item) => deepEqual(item, value))) {
    errors.push(`${path}: value ${JSON.stringify(value)} is not in enum ${JSON.stringify(schema.enum)}`);
  }
  if (typeof value === "string") {
    if (schema.minLength !== undefined && value.length < schema.minLength) {
      errors.push(`${path}: string shorter than ${schema.minLength}`);
    }
    if (schema.maxLength !== undefined && value.length > schema.maxLength) {
      errors.push(`${path}: string longer than ${schema.maxLength}`);
    }
    if (schema.pattern !== undefined && !new RegExp(schema.pattern).test(value)) {
      errors.push(`${path}: string does not match pattern ${schema.pattern}`);
    }
  }
  if (typeof value === "number" || typeof value === "bigint") {
    if (schema.minimum !== undefined && Number(value) < schema.minimum) {
      errors.push(`${path}: number below minimum ${schema.minimum}`);
    }
    if (schema.maximum !== undefined && Number(value) > schema.maximum) {
      errors.push(`${path}: number above maximum ${schema.maximum}`);
    }
  }
  if (Array.isArray(value)) {
    if (schema.minItems !== undefined && value.length < schema.minItems) {
      errors.push(`${path}: array shorter than ${schema.minItems}`);
    }
    if (schema.maxItems !== undefined && value.length > schema.maxItems) {
      errors.push(`${path}: array longer than ${schema.maxItems}`);
    }
    if (schema.uniqueItems === true) {
      for (let i = 0; i < value.length; i += 1) {
        for (let j = i + 1; j < value.length; j += 1) {
          if (deepEqual(value[i], value[j])) {
            errors.push(`${path}: duplicate array item at ${i} and ${j}`);
          }
        }
      }
    }
    if (schema.items !== undefined) {
      value.forEach((item, index) => {
        errors.push(...validate(schema.items, item, root, `${path}[${index}]`));
      });
    }
  }
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    for (const key of schema.required ?? []) {
      if (!Object.hasOwn(value, key)) {
        errors.push(`${path}: missing required property ${key}`);
      }
    }
    if (schema.minProperties !== undefined && Object.keys(value).length < schema.minProperties) {
      errors.push(`${path}: fewer than ${schema.minProperties} properties`);
    }
    if (schema.propertyNames !== undefined) {
      for (const key of Object.keys(value)) {
        errors.push(...validate(schema.propertyNames, key, root, `${path} property ${JSON.stringify(key)}`));
      }
    }
    const properties = schema.properties ?? {};
    const patterns = Object.entries(schema.patternProperties ?? {});
    for (const [key, child] of Object.entries(value)) {
      let matched = false;
      if (Object.hasOwn(properties, key)) {
        matched = true;
        errors.push(...validate(properties[key], child, root, `${path}.${key}`));
      }
      for (const [pattern, childSchema] of patterns) {
        if (new RegExp(pattern).test(key)) {
          matched = true;
          errors.push(...validate(childSchema, child, root, `${path}.${key}`));
        }
      }
      if (!matched && schema.additionalProperties !== undefined) {
        if (schema.additionalProperties === false) {
          errors.push(`${path}: additional property ${key} is not allowed`);
        } else if (schema.additionalProperties !== true) {
          errors.push(...validate(schema.additionalProperties, child, root, `${path}.${key}`));
        }
      }
    }
  }
  if (schema.allOf !== undefined) {
    for (const sub of schema.allOf) {
      errors.push(...validate(sub, value, root, path));
    }
  }
  if (schema.anyOf !== undefined) {
    const ok = schema.anyOf.some((sub) => validate(sub, value, root, path).length === 0);
    if (!ok) errors.push(`${path}: does not match any anyOf branch`);
  }
  if (schema.oneOf !== undefined) {
    const matches = schema.oneOf.filter((sub) => validate(sub, value, root, path).length === 0);
    if (matches.length !== 1) errors.push(`${path}: matched ${matches.length} oneOf branches, expected 1`);
  }
  return errors;
}
